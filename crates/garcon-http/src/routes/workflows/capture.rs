use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    rc::Rc,
};

use garcon_base::domain_error::{DomainError, as_domain_error};
use garcon_contract::{
    error_codes::ErrorCode,
    file_contracts::{CanonicalFileIdentity, FileRevision, FileRevisionResponse},
    project_resolution::ProjectResolution,
    workflow_capture::{
        WorkflowCaptureBuffer, WorkflowCaptureOrigin, WorkflowCaptureRequest,
        WorkflowCaptureResponse, WorkflowCapturedFile,
    },
    workflows::{WORKFLOW_MAX_BUNDLE_BYTES, WorkflowBundle},
};
use garcon_interface::{
    execution_runtime::ExecutionProjectInspectRequest,
    files::{ExecutionFileTarget, ExecutionFilesService},
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_remote_client::executor_manager::ExecutorManager;
use http::{Method, StatusCode};
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
};

use super::super::project_path_resolver::UnavailableProject;
use super::{WORKFLOWS_PATH, browser_route, request_body};

const FILE_CALL_TIMEOUT_MS: f64 = 30_000.0;

pub fn create_workflow_capture_routes(executors: Rc<ExecutorManager>) -> RouteMap<Route> {
    let route = browser_route(move |request, _url, access| {
        let executors = executors.clone();
        let signal = access.signal().clone();
        async move {
            let body: WorkflowCaptureRequest = request_body(request).await?;
            capture(&executors, body, signal).await
        }
    });
    let mut routes = RouteMap::new();
    routes
        .entry(format!("{WORKFLOWS_PATH}/capture"))
        .or_default()
        .insert(Method::POST, route);
    routes
}

async fn capture(
    executors: &ExecutorManager,
    request: WorkflowCaptureRequest,
    signal: CancellationToken,
) -> RouteResult {
    if let Some(problem) = request.problem() {
        return Err(
            DomainError::new(ErrorCode::WORKFLOW_VALIDATION_FAILED, problem, 400, false).into(),
        );
    }
    let executor = executors.require_executor(&request.executor_id)?;
    let resolution = executor
        .get_project_service(None)
        .await?
        .inspect(
            ExecutionProjectInspectRequest {
                project_path: request.project_path.clone(),
                include_git_repository: None,
            },
            Some(ExecutorCallOptions {
                signal: Some(signal.clone()),
                ..Default::default()
            }),
        )
        .await?
        .resolution;
    let root = match resolution {
        ProjectResolution::Available {
            effective_project_key,
        } => effective_project_key,
        ProjectResolution::Unavailable { reason } => {
            return UnavailableProject {
                path: request.project_path,
                reason,
            }
            .response();
        }
    };
    let files = executor.get_files_service(None).await?;
    let sources = Sources {
        files: files.as_ref(),
        root,
        signal,
    };
    Ok(json_response(
        StatusCode::OK,
        &sources.capture(request).await?,
    )?)
}

struct Sources<'a> {
    files: &'a dyn ExecutionFilesService,
    root: String,
    signal: CancellationToken,
}

struct Resolved {
    path: String,
    origin: Origin,
}

enum Origin {
    File(Option<FileRevision>),
    Buffer {
        revision: FileRevision,
        buffer: WorkflowCaptureBuffer,
        target: ExecutionFileTarget,
    },
}

impl Sources<'_> {
    fn options(&self) -> Option<ExecutorCallOptions> {
        Some(ExecutorCallOptions {
            signal: Some(self.signal.clone()),
            timeout_ms: Some(FILE_CALL_TIMEOUT_MS),
            ..Default::default()
        })
    }

    fn target(&self, path: &str) -> ExecutionFileTarget {
        ExecutionFileTarget {
            project_path: self.root.clone(),
            file_path: path.to_owned(),
        }
    }

    async fn identity(&self, target: ExecutionFileTarget) -> ExecutorResult<CanonicalFileIdentity> {
        self.files.identity(target, self.options()).await
    }

    async fn revision(&self, target: ExecutionFileTarget) -> ExecutorResult<FileRevision> {
        match self.files.revision(target, self.options()).await? {
            FileRevisionResponse::Ready { revision } => Ok(revision),
            FileRevisionResponse::Missing => Err(DomainError::new(
                ErrorCode::FILE_NOT_FOUND,
                "File or directory not found",
                404,
                false,
            )
            .into()),
        }
    }

    async fn capture(
        &self,
        request: WorkflowCaptureRequest,
    ) -> ExecutorResult<WorkflowCaptureResponse> {
        let root_path = self.resolve_root(&request).await?;
        let mut resolved = Vec::with_capacity(request.files.len());
        for file in request.files {
            let origin = match (file.buffer, file.expected_revision) {
                (None, expected) => Origin::File(expected),
                (Some(buffer), Some(revision)) => {
                    let target = ExecutionFileTarget {
                        project_path: buffer.identity.canonical_file_root_path.clone(),
                        file_path: buffer.identity.normalized_relative_path.clone(),
                    };
                    if self.identity(target.clone()).await? != buffer.identity {
                        return Err(buffer_mismatch(&file.path));
                    }
                    Origin::Buffer {
                        revision,
                        buffer,
                        target,
                    }
                }
                (Some(_), None) => return Err(revision_conflict(&file.path)),
            };
            resolved.push(Resolved {
                path: file.path,
                origin,
            });
        }
        let (bundle_files, captured) = self.read(resolved).await?;
        self.confirm(&root_path, &captured).await?;
        Ok(WorkflowCaptureResponse {
            executor_id: request.executor_id,
            root_path,
            bundle: WorkflowBundle {
                entry: request.entry,
                files: bundle_files,
            },
            files: captured,
        })
    }

    async fn resolve_root(&self, request: &WorkflowCaptureRequest) -> ExecutorResult<String> {
        let mut root = None;
        for file in &request.files {
            let identity = self.identity(self.target(&file.path)).await?;
            if identity.normalized_relative_path != file.path {
                return Err(alias(&file.path, &identity.normalized_relative_path));
            }
            let root = root.get_or_insert_with(|| identity.canonical_file_root_path.clone());
            if *root != identity.canonical_file_root_path {
                return Err(changed_during_capture());
            }
        }
        root.ok_or_else(|| DomainError::new_validation("No workflow source files").into())
    }

    async fn read(
        &self,
        files: Vec<Resolved>,
    ) -> ExecutorResult<(BTreeMap<String, String>, Vec<WorkflowCapturedFile>)> {
        let mut contents = BTreeMap::new();
        let mut captured = Vec::with_capacity(files.len());
        let mut revisions = BTreeSet::new();
        let mut total = 0usize;
        for Resolved { path, origin } in files {
            let (revision, content, origin) = match origin {
                Origin::File(expected) => {
                    let read = self.files.read(self.target(&path), self.options()).await?;
                    if expected.is_some_and(|expected| expected != read.revision) {
                        return Err(revision_conflict(&path));
                    }
                    let content = String::from_utf8(read.bytes).map_err(|_| not_utf8(&path))?;
                    (read.revision, content, WorkflowCaptureOrigin::File)
                }
                Origin::Buffer {
                    revision,
                    buffer,
                    target,
                } => {
                    if self.revision(self.target(&path)).await? != revision {
                        return Err(revision_conflict(&path));
                    }
                    if self.revision(target).await? != revision {
                        return Err(buffer_mismatch(&path));
                    }
                    (revision, buffer.content, WorkflowCaptureOrigin::Buffer)
                }
            };
            total = total.saturating_add(content.len());
            if total > WORKFLOW_MAX_BUNDLE_BYTES {
                return Err(too_large());
            }
            if !revisions.insert(revision.clone()) {
                return Err(duplicate(&path));
            }
            contents.insert(path.clone(), content);
            captured.push(WorkflowCapturedFile {
                path,
                revision,
                origin,
            });
        }
        Ok((contents, captured))
    }

    async fn confirm(&self, root: &str, captured: &[WorkflowCapturedFile]) -> ExecutorResult<()> {
        for file in captured {
            let identity = self
                .identity(self.target(&file.path))
                .await
                .map_err(changed_if_moved)?;
            if identity.normalized_relative_path != file.path
                || identity.canonical_file_root_path != root
            {
                return Err(changed_during_capture());
            }
            let revision = self
                .revision(self.target(&file.path))
                .await
                .map_err(changed_if_moved)?;
            if revision != file.revision {
                return Err(changed_during_capture());
            }
        }
        Ok(())
    }
}

fn capture_error(code: ErrorCode, message: String, status: u16) -> Box<dyn Error> {
    DomainError::new(code, message, status, false).into()
}

fn alias(path: &str, resolved: &str) -> Box<dyn Error> {
    capture_error(
        ErrorCode::WORKFLOW_CAPTURE_ALIAS,
        format!("{path:?} is an alias of {resolved:?}; list the file by its own path"),
        409,
    )
}

fn duplicate(path: &str) -> Box<dyn Error> {
    capture_error(
        ErrorCode::WORKFLOW_CAPTURE_ALIAS,
        format!("{path:?} names a file that is already listed under another path"),
        409,
    )
}

fn buffer_mismatch(path: &str) -> Box<dyn Error> {
    capture_error(
        ErrorCode::WORKFLOW_CAPTURE_BUFFER_MISMATCH,
        format!("The unsaved content supplied for {path:?} belongs to a different document"),
        409,
    )
}

fn revision_conflict(path: &str) -> Box<dyn Error> {
    capture_error(
        ErrorCode::FILE_REVISION_CONFLICT,
        format!("{path:?} changed since it was opened"),
        409,
    )
}

fn not_utf8(path: &str) -> Box<dyn Error> {
    capture_error(
        ErrorCode::WORKFLOW_CAPTURE_NOT_UTF8,
        format!("{path:?} is not UTF-8 text"),
        422,
    )
}

fn too_large() -> Box<dyn Error> {
    capture_error(
        ErrorCode::WORKFLOW_CAPTURE_TOO_LARGE,
        format!("Workflow sources exceed {WORKFLOW_MAX_BUNDLE_BYTES} bytes"),
        413,
    )
}

fn changed_during_capture() -> Box<dyn Error> {
    DomainError::new(
        ErrorCode::FILE_CHANGED_DURING_READ,
        "Workflow sources changed while they were being captured",
        409,
        true,
    )
    .into()
}

fn changed_if_moved(error: Box<dyn Error>) -> Box<dyn Error> {
    let moved = as_domain_error(error.as_ref()).is_some_and(|error| {
        [
            ErrorCode::FILE_NOT_FOUND,
            ErrorCode::FILE_OUTSIDE_ROOT,
            ErrorCode::FILE_PATH_MUST_IDENTIFY_FILE,
            ErrorCode::FILE_REVISION_CONFLICT,
        ]
        .contains(&error.code)
    });
    if moved {
        changed_during_capture()
    } else {
        error
    }
}

#[cfg(test)]
mod tests;
