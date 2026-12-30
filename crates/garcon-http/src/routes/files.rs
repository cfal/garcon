mod media_type;
#[cfg(test)]
mod tests;

use std::{error::Error, rc::Rc};

use bytes::Bytes;
use garcon_base::{http_error::status_code, path_boundary::PROJECT_BOUNDARY_ERROR_CODE};
use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    error_codes::ErrorCode,
    executors::effective_executor_id,
    file_contracts::{
        CreateDirectoryRequest, FILE_REVISION_HEADER, FileIdentityResponse, ReadTextResponse,
        http_requests::SaveTextHttpRequest,
    },
    project_resolution::ProjectResolution,
};
use garcon_interface::{
    domain_error::{DomainError, as_domain_error},
    execution_runtime::ExecutionProjectInspectRequest,
    files::{
        ExecutionDirectoryCreation, ExecutionDirectoryRequest, ExecutionFileListRequest,
        ExecutionFileSave, ExecutionFileTarget, ExecutionFilesService,
    },
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_js::json::drop_value;
use garcon_remote_client::executor_manager::ExecutorManager;
use http::{HeaderValue, Method, Response, StatusCode, header::CONTENT_TYPE};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::{deserialize_request, json_response, read_json_body},
    listener::HttpRequest,
    route_error::{Envelope, RouteError, body_read_refusal},
};

use super::{
    executor_target::{CapturedExecutor, capture_executor, query_value},
    project_path_resolver::{ProjectPath, UnavailableProject, check_binding, project_path},
};

const FILE_LIST_TRUNCATED: &str = "x-garcon-file-list-truncated";

#[derive(Clone, Copy)]
enum FilesOperation {
    Tree,
    Browse,
    CreateDirectory,
    Read(ProjectRead),
    SaveText,
}

#[derive(Clone, Copy)]
enum ProjectRead {
    List,
    Identity,
    Revision,
    Content,
    Text,
}

pub fn create_files_routes(
    registry: Rc<ChatRegistry>,
    executors: Rc<ExecutorManager>,
) -> RouteMap<Route> {
    use FilesOperation::*;

    let files = Rc::new(FilesRoutes {
        registry,
        executors,
    });
    let mut routes = RouteMap::new();
    for (path, method, operation) in [
        ("/api/v1/files/tree", Method::GET, Tree),
        ("/api/v1/files/browse", Method::GET, Browse),
        ("/api/v1/files/directories", Method::POST, CreateDirectory),
        ("/api/v1/files/list", Method::GET, Read(ProjectRead::List)),
        (
            "/api/v1/files/identity",
            Method::GET,
            Read(ProjectRead::Identity),
        ),
        (
            "/api/v1/files/revision",
            Method::GET,
            Read(ProjectRead::Revision),
        ),
        (
            "/api/v1/files/content",
            Method::GET,
            Read(ProjectRead::Content),
        ),
        ("/api/v1/files/text", Method::GET, Read(ProjectRead::Text)),
        ("/api/v1/files/text", Method::PUT, SaveText),
    ] {
        let files = files.clone();
        let route = Route::new(Default::default(), move |request, url, _| {
            let files = files.clone();
            async move {
                let signal = request.body().cancellation().clone();
                match files.handle(operation, request, &url, &signal).await {
                    Ok(response) => Ok(response),
                    Err(error) => match body_read_refusal(error.as_ref()) {
                        Some(refusal) => Ok(refusal),
                        None if signal.is_cancelled() => {
                            Ok(Response::builder().status(499).body(None)?)
                        }
                        None => RouteError::reported(error).into_response(),
                    },
                }
            }
        });
        let route = if matches!(operation, CreateDirectory | SaveText) {
            route.workspace_mutation()
        } else {
            route
        };
        routes.entry(path.into()).or_default().insert(method, route);
    }
    routes
}

struct FilesRoutes {
    registry: Rc<ChatRegistry>,
    executors: Rc<ExecutorManager>,
}

struct ProjectFiles {
    service: Rc<dyn ExecutionFilesService>,
    path: ProjectPath,
}

impl ProjectFiles {
    fn file_target(&self, url: &Url) -> Result<ExecutionFileTarget, DomainError> {
        Ok(ExecutionFileTarget {
            project_path: self.path.0.clone(),
            file_path: file_path(url)?.0,
        })
    }
}

impl FilesRoutes {
    async fn service(&self, executor: &str) -> ExecutorResult<Rc<dyn ExecutionFilesService>> {
        self.executors
            .require_executor(executor)?
            .get_files_service(None)
            .await
    }

    async fn project(
        &self,
        target: &CapturedExecutor,
        url: &Url,
        signal: &CancellationToken,
    ) -> ExecutorResult<Result<ProjectFiles, UnavailableProject>> {
        let path = project_path(target, url)?;
        let executor = self.executors.require_executor(&target.executor_id)?;
        let resolution = executor
            .get_project_service(None)
            .await?
            .inspect(
                ExecutionProjectInspectRequest {
                    project_path: path.0.clone(),
                    include_git_repository: None,
                },
                Some(ExecutorCallOptions {
                    signal: Some(signal.clone()),
                    ..Default::default()
                }),
            )
            .await?
            .resolution;
        check_binding(&self.registry, target)?;
        let effective_project_key = match resolution {
            ProjectResolution::Available {
                effective_project_key,
            } => effective_project_key,
            ProjectResolution::Unavailable { reason } => {
                return Ok(Err(UnavailableProject { path, reason }));
            }
        };
        let service = executor.get_files_service(None).await?;
        check_binding(&self.registry, target)?;
        Ok(Ok(ProjectFiles {
            service,
            path: ProjectPath(effective_project_key),
        }))
    }

    async fn handle(
        &self,
        operation: FilesOperation,
        request: HttpRequest,
        url: &Url,
        signal: &CancellationToken,
    ) -> RouteResult {
        use FilesOperation::*;

        let target = capture_executor(url, &self.registry)?;
        let options = Some(ExecutorCallOptions {
            signal: Some(signal.clone()),
            timeout_ms: Some(30_000.0),
            ..Default::default()
        });
        match operation {
            Tree | Browse => {
                let service = self.service(&target.executor_id).await?;
                let input = ExecutionDirectoryRequest {
                    directory_path: query_value(url, "path")
                        .filter(|path| !path.is_empty())
                        .map(|path| path.into_owned()),
                };
                if matches!(operation, Tree) {
                    return match service.tree(input, options).await {
                        Ok(result) => Ok(json_response(StatusCode::OK, &result)?),
                        Err(error) => tree_error(error),
                    };
                }
                Ok(json_response(
                    StatusCode::OK,
                    &service.browse(input, options).await?,
                )?)
            }
            CreateDirectory => {
                let parent_path = file_path(url)?;
                let creation = directory_body(read_json_body(request).await?)?;
                let service = self.service(&target.executor_id).await?;
                let result = service
                    .create_directory(
                        ExecutionDirectoryCreation {
                            parent_path: parent_path.0,
                            name: creation.name,
                        },
                        options,
                    )
                    .await?;
                Ok(json_response(StatusCode::CREATED, &result)?)
            }
            SaveText => {
                let SaveTextHttpRequest(save) = save_body(read_json_body(request).await?)?;
                if let Some(captured) = &target.chat {
                    let current = self
                        .registry
                        .get_chat(&captured.chat_id)
                        .filter(|chat| chat.project_path == captured.project_path)
                        .ok_or_else(|| {
                            DomainError::new(
                                ErrorCode::PROJECT_PATH_CHANGED,
                                "Project target changed while reading the request",
                                409,
                                true,
                            )
                        })?;
                    if effective_executor_id(current.executor_id.as_deref()) != target.executor_id {
                        return Err(DomainError::new(
                            ErrorCode::STALE_CHAT_OWNERSHIP,
                            "The chat executor changed",
                            409,
                            false,
                        )
                        .into());
                    }
                }
                let project = match self.project(&target, url, signal).await? {
                    Ok(project) => project,
                    Err(unavailable) => return unavailable.response(),
                };
                let result = project
                    .service
                    .save(
                        ExecutionFileSave {
                            target: project.file_target(url)?,
                            request: save,
                        },
                        options,
                    )
                    .await?;
                Ok(json_response(StatusCode::OK, &result)?)
            }
            Read(operation) => {
                let project = match self.project(&target, url, signal).await? {
                    Ok(project) => project,
                    Err(unavailable) => return unavailable.response(),
                };
                project_read(operation, project, url, options).await
            }
        }
    }
}

async fn project_read(
    operation: ProjectRead,
    project: ProjectFiles,
    url: &Url,
    options: Option<ExecutorCallOptions>,
) -> RouteResult {
    use ProjectRead::*;
    match operation {
        List => {
            let result = project
                .service
                .list(
                    ExecutionFileListRequest {
                        project_path: project.path.0,
                    },
                    options,
                )
                .await?;
            let mut response = json_response(StatusCode::OK, &result.files)?;
            if result.truncated {
                response
                    .headers_mut()
                    .insert(FILE_LIST_TRUNCATED, HeaderValue::from_static("true"));
            }
            Ok(response)
        }
        Identity => {
            let identity = project
                .service
                .identity(project.file_target(url)?, options)
                .await?;
            Ok(json_response(
                StatusCode::OK,
                &FileIdentityResponse {
                    success: true,
                    identity,
                },
            )?)
        }
        Revision => Ok(json_response(
            StatusCode::OK,
            &project
                .service
                .revision(project.file_target(url)?, options)
                .await?,
        )?),
        Content | Text => {
            let result = project
                .service
                .read(project.file_target(url)?, options)
                .await?;
            if matches!(operation, Text) {
                let Ok(content) = String::from_utf8(result.bytes) else {
                    let error = Envelope::new(
                        StatusCode::BAD_REQUEST,
                        ErrorCode::FILE_INVALID_UTF8.as_str(),
                        "File is not valid UTF-8",
                        false,
                    )
                    .with_field("revision", Some(&result.revision))?;
                    return RouteError::from(error).into_response();
                };
                return Ok(json_response(
                    StatusCode::OK,
                    &ReadTextResponse {
                        content,
                        path: result.path,
                        revision: result.revision,
                    },
                )?);
            }
            Ok(Response::builder()
                .header(CONTENT_TYPE, media_type::content_type(&result.path))
                .header(FILE_REVISION_HEADER, result.revision)
                .body(Some(Bytes::from(result.bytes)))?)
        }
    }
}

struct FilePath(String);

fn file_path(url: &Url) -> Result<FilePath, DomainError> {
    query_value(url, "path")
        .filter(|path| {
            !path.is_empty()
                && !path.contains('\0')
                && path.encode_utf16().take(4097).count() <= 4096
        })
        .map(|path| FilePath(path.into_owned()))
        .ok_or_else(|| DomainError::new_validation("Invalid file path"))
}

fn directory_body(body: Value) -> ExecutorResult<CreateDirectoryRequest> {
    file_body(
        body,
        &["executorId", "path", "parentPath"],
        "Directory",
        "A directory name is required",
    )
}

fn save_body(body: Value) -> ExecutorResult<SaveTextHttpRequest> {
    file_body(
        body,
        &["executorId", "chatId", "projectPath", "filePath"],
        "File",
        "Content, expectedRevision, and conflictResolution are required",
    )
}

fn file_body<T: DeserializeOwned>(
    body: Value,
    fields: &[&str],
    label: &str,
    message: &str,
) -> ExecutorResult<T> {
    let result = reject_body_target(&body, fields, label).and_then(|()| {
        deserialize_request(&body, ErrorCode::VALIDATION_FAILED.as_str())
            .map_err(|_| DomainError::new_validation(message))
    });
    drop_value(body);
    Ok(result?)
}

fn reject_body_target(body: &Value, fields: &[&str], label: &str) -> Result<(), DomainError> {
    if body
        .as_object()
        .is_some_and(|body| fields.iter().any(|field| body.contains_key(*field)))
    {
        return Err(DomainError::new_validation(format!(
            "{label} targets must be supplied in the URL, not the request body"
        )));
    }
    Ok(())
}

fn tree_error(error: Box<dyn Error>) -> RouteResult {
    let Some(domain) = as_domain_error(error.as_ref()) else {
        return Err(error);
    };
    let code = match domain.code {
        ErrorCode::FILE_OUTSIDE_ROOT => PROJECT_BOUNDARY_ERROR_CODE,
        ErrorCode::FILE_NOT_FOUND => "FILE_TREE_DIRECTORY_NOT_FOUND",
        ErrorCode::FILE_DIRECTORY_REQUIRED => "FILE_TREE_DIRECTORY_REQUIRED",
        ErrorCode::FILE_PERMISSION_DENIED => "FILE_TREE_PERMISSION_DENIED",
        _ => domain.code.as_str(),
    };
    RouteError::envelope(
        status_code(domain.status),
        code,
        domain.message.as_str(),
        domain.retryable,
    )
    .into_response()
}
