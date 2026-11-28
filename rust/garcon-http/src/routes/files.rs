//! Browser file operations on the selected executor.

mod media_type;

use std::{error::Error, rc::Rc};

use bytes::Bytes;
use garcon_base::{
    domain_error::{DomainError, as_domain_error},
    errors::ErrorInput,
    http_body::{JsonBodyError, MalformedJsonError, parse_json_body},
    http_error::{json_error, json_error_from_unknown},
    path_boundary::{PROJECT_BOUNDARY_ERROR_CODE, PROJECT_BOUNDARY_ERROR_MESSAGE},
};
use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    error_codes::ErrorCode,
    executors::effective_executor_id,
    file_contracts::{
        FILE_REVISION_HEADER, ReadTextResponse, parse_create_directory_request,
        parse_save_text_request,
    },
    project_resolution::{ProjectResolution, ProjectUnavailableReason},
};
use garcon_execution::executor_manager::ExecutorManager;
use garcon_interface::{
    execution_runtime::ExecutionProjectInspectRequest,
    files::{
        ExecutionDirectoryCreation, ExecutionDirectoryRequest, ExecutionFileListRequest,
        ExecutionFileSave, ExecutionFileTarget, ExecutionFilesService,
    },
    resources::{ExecutorCallOptions, ExecutorResult},
};
use http::{HeaderValue, Method, Response, StatusCode, header::CONTENT_TYPE};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route::malformed_json_response,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
    listener::HttpRequest,
};

use super::executor_target::{CapturedExecutor, capture_executor, query_value};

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
        routes.entry(path.into()).or_default().insert(
            method,
            Route::new(Default::default(), move |request, url, _| {
                let files = files.clone();
                async move {
                    let signal = request.body().cancellation().clone();
                    match files.handle(operation, request, &url, &signal).await {
                        Ok(response) => Ok(response),
                        Err(error) if error.is::<MalformedJsonError>() => {
                            Ok(malformed_json_response())
                        }
                        Err(_) if signal.is_cancelled() => {
                            Ok(Response::builder().status(499).body(None)?)
                        }
                        Err(error) => Ok(json_error_from_unknown(
                            ErrorInput::Error(error.as_ref()),
                            None,
                            None,
                            None,
                        )?
                        .map(Some)),
                    }
                }
            }),
        );
    }
    routes
}

struct FilesRoutes {
    registry: Rc<ChatRegistry>,
    executors: Rc<ExecutorManager>,
}

struct ProjectFiles {
    service: Rc<dyn ExecutionFilesService>,
    path: String,
}

impl ProjectFiles {
    fn file_target(&self, url: &Url) -> Result<ExecutionFileTarget, DomainError> {
        Ok(ExecutionFileTarget {
            project_path: self.path.clone(),
            file_path: file_path(url)?,
        })
    }
}

struct UnavailableProject {
    path: String,
    reason: ProjectUnavailableReason,
}

impl UnavailableProject {
    fn response(self) -> RouteResult {
        let path = self.path;
        let (message, status, code) = match self.reason {
            ProjectUnavailableReason::NotFound => {
                (format!("Project path not found: {path}"), 404.0, None)
            }
            ProjectUnavailableReason::OutsideBase => (
                PROJECT_BOUNDARY_ERROR_MESSAGE.to_owned(),
                403.0,
                Some(PROJECT_BOUNDARY_ERROR_CODE),
            ),
            ProjectUnavailableReason::NotADirectory => (
                format!("Project path is not a directory: {path}"),
                400.0,
                Some("PROJECT_PATH_NOT_DIRECTORY"),
            ),
            ProjectUnavailableReason::PermissionDenied => (
                format!("Project folder cannot be accessed: {path}"),
                403.0,
                Some("VALIDATION_FAILED"),
            ),
        };
        Ok(json_error(message, status, code, Some(false), None)?.map(Some))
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
        let path = match &target.chat {
            Some(chat) if chat.project_path.is_empty() => {
                return Err(DomainError::new(
                    ErrorCode::VALIDATION_FAILED,
                    "Chat not found or missing projectPath",
                    404,
                    false,
                )
                .into());
            }
            Some(chat) => chat.project_path.clone(),
            None => query_value(url, "projectPath")
                .filter(|path| !path.is_empty())
                .ok_or_else(|| DomainError::new_validation("chatId or projectPath is required"))?
                .into_owned(),
        };
        let executor = self.executors.require_executor(&target.executor_id)?;
        let resolution = executor
            .get_project_service(None)
            .await?
            .inspect(
                ExecutionProjectInspectRequest {
                    project_path: path.clone(),
                    include_git_repository: None,
                },
                Some(ExecutorCallOptions {
                    signal: Some(signal.clone()),
                    ..Default::default()
                }),
            )
            .await?
            .resolution;
        self.check_binding(target)?;
        let effective_project_key = match resolution {
            ProjectResolution::Available {
                effective_project_key,
            } => effective_project_key,
            ProjectResolution::Unavailable { reason } => {
                return Ok(Err(UnavailableProject { path, reason }));
            }
        };
        let service = executor.get_files_service(None).await?;
        self.check_binding(target)?;
        Ok(Ok(ProjectFiles {
            service,
            path: effective_project_key,
        }))
    }

    fn check_binding(&self, target: &CapturedExecutor) -> Result<(), DomainError> {
        if let Some(captured) = &target.chat
            && !self
                .registry
                .get_chat(&captured.chat_id)
                .is_some_and(|current| {
                    current.project_path == captured.project_path
                        && effective_executor_id(current.executor_id.as_deref())
                            == target.executor_id
                })
        {
            return Err(DomainError::new(
                ErrorCode::PROJECT_PATH_CHANGED,
                "Project target changed during inspection",
                409,
                true,
            ));
        }
        Ok(())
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
                let body = json_body(request).await?;
                reject_body_target(&body, &["executorId", "path", "parentPath"], "Directory")?;
                let creation = parse_create_directory_request(&body)
                    .ok_or_else(|| DomainError::new_validation("A directory name is required"))?;
                let service = self.service(&target.executor_id).await?;
                let result = service
                    .create_directory(
                        ExecutionDirectoryCreation {
                            parent_path,
                            name: creation.name,
                        },
                        options,
                    )
                    .await?;
                Ok(json_response(StatusCode::CREATED, &result)?)
            }
            SaveText => {
                let body = json_body(request).await?;
                reject_body_target(
                    &body,
                    &["executorId", "chatId", "projectPath", "filePath"],
                    "File",
                )?;
                let save = parse_save_text_request(&body).ok_or_else(|| {
                    DomainError::new_validation(
                        "Content, expectedRevision, and conflictResolution are required",
                    )
                })?;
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
                        project_path: project.path,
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
                &json!({ "success": true, "identity": identity }),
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
                return Ok(json_response(
                    StatusCode::OK,
                    &ReadTextResponse {
                        content: String::from_utf8_lossy(&result.bytes).into_owned(),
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

fn file_path(url: &Url) -> Result<String, DomainError> {
    query_value(url, "path")
        .filter(|path| {
            !path.is_empty()
                && !path.contains('\0')
                && path.encode_utf16().take(4097).count() <= 4096
        })
        .map(|path| path.into_owned())
        .ok_or_else(|| DomainError::new_validation("Invalid file path"))
}

async fn json_body(request: HttpRequest) -> ExecutorResult<Value> {
    match parse_json_body(request).await {
        Ok(body) => Ok(body),
        Err(JsonBodyError::Malformed(error)) => Err(error.into()),
        Err(JsonBodyError::Read(error)) => Err(error as Box<dyn Error>),
    }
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
    Ok(json_error(
        &domain.message,
        f64::from(domain.status),
        Some(code),
        Some(domain.retryable),
        None,
    )?
    .map(Some))
}
