use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    rc::Rc,
    time::Duration,
};

use garcon_contract::{
    error_codes::ErrorCode,
    executor_path::is_canonical_executor_path,
    file_contracts::{
        CanonicalFileIdentity, FileRevision, FileRevisionResponse, FileTreeEntryType,
    },
    project_resolution::ProjectResolution,
    workflow_capture::{
        WorkflowCaptureFile, WorkflowCaptureOrigin, WorkflowCaptureRequest,
        WorkflowCaptureResponse, WorkflowCapturedFile,
    },
    workflows::{WORKFLOW_MAX_BUNDLE_BYTES, WorkflowBundle},
};
use garcon_interface::domain_error::{DomainError, as_domain_error};
use garcon_interface::{
    execution_runtime::ExecutionProjectInspectRequest,
    files::{ExecutionFileReadRequest, ExecutionFileTarget, ExecutionFilesService},
    resources::{ExecutorCallOptions, ExecutorResult},
};
use garcon_remote_client::executor_manager::ExecutorManager;
use http::{Method, StatusCode};
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_codec::{JsonCodec, json_bytes_response, read_bounded_body},
    listener::HttpRequest,
};

use super::super::project_path_resolver::{ProjectPath, UnavailableProject};
use super::{
    CAPTURE_BODY, REPLY_LIMIT, WORKFLOW_BODIES, WORKFLOWS_PATH, browser_route, codec_failure,
};

const CAPTURE_TIMEOUT: Duration = Duration::from_secs(30);

pub fn create_workflow_capture_routes(
    executors: Rc<ExecutorManager>,
    codec: Rc<JsonCodec>,
) -> RouteMap<Route> {
    capture_routes(executors, codec, CAPTURE_TIMEOUT)
}

fn capture_routes(
    executors: Rc<ExecutorManager>,
    codec: Rc<JsonCodec>,
    deadline: Duration,
) -> RouteMap<Route> {
    let route = browser_route(move |request, _url, access, _context| {
        let executors = executors.clone();
        let codec = codec.clone();
        let signal = access.signal().child_token();
        async move {
            let _cancel = signal.clone().drop_guard();
            tokio::time::timeout(deadline, capture_route(&executors, &codec, request, signal))
                .await
                .map_err(|_| {
                    DomainError::new(
                        ErrorCode::REQUEST_TIMEOUT,
                        "Workflow source capture timed out",
                        504,
                        true,
                    )
                })?
        }
    });
    let mut routes = RouteMap::new();
    routes
        .entry(format!("{WORKFLOWS_PATH}/capture"))
        .or_default()
        .insert(Method::POST, route);
    routes
}

async fn capture_route(
    executors: &ExecutorManager,
    codec: &JsonCodec,
    request: HttpRequest,
    signal: CancellationToken,
) -> RouteResult {
    let body = read_bounded_body(request, CAPTURE_BODY, WORKFLOW_BODIES).await?;
    let request: WorkflowCaptureRequest = codec
        .decode(
            body,
            ErrorCode::WORKFLOW_VALIDATION_FAILED.as_str(),
            &signal,
        )
        .await
        .map_err(codec_failure)?;
    let captured = match capture(executors, request, signal.clone()).await? {
        Capture::Ready(captured) => *captured,
        Capture::Unavailable(project) => return project.response(),
    };
    let encoded = codec
        .encode_from(
            captured,
            CapturedSources::into_response,
            REPLY_LIMIT,
            &signal,
        )
        .await
        .map_err(codec_failure)?;
    Ok(json_bytes_response(StatusCode::OK, encoded))
}

enum Capture {
    Ready(Box<CapturedSources>),
    Unavailable(UnavailableProject),
}

struct CapturedSources {
    executor_id: garcon_contract::executors::ExecutorId,
    root_path: String,
    bundle: WorkflowBundle,
    files: Vec<WorkflowCapturedFile>,
}

impl CapturedSources {
    fn into_response(self) -> WorkflowCaptureResponse {
        WorkflowCaptureResponse {
            executor_id: self.executor_id,
            root_path: self.root_path,
            bundle_digest: self.bundle.digest(),
            bundle: self.bundle,
            files: self.files,
        }
    }
}

async fn capture(
    executors: &ExecutorManager,
    request: WorkflowCaptureRequest,
    signal: CancellationToken,
) -> ExecutorResult<Capture> {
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
            return Ok(Capture::Unavailable(UnavailableProject {
                path: ProjectPath(request.project_path),
                reason,
            }));
        }
    };
    let files = executor.get_files_service(None).await?;
    let sources = Sources {
        files: files.as_ref(),
        root,
        signal,
    };
    Ok(Capture::Ready(Box::new(sources.capture(request).await?)))
}

struct Sources<'a> {
    files: &'a dyn ExecutionFilesService,
    root: String,
    signal: CancellationToken,
}

impl Sources<'_> {
    fn options(&self) -> Option<ExecutorCallOptions> {
        Some(ExecutorCallOptions {
            signal: Some(self.signal.clone()),
            timeout_ms: Some(CAPTURE_TIMEOUT.as_secs_f64() * 1000.0),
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
        let identity = self.files.identity(target, self.options()).await?;
        if identity.r#type != FileTreeEntryType::File {
            return Err(DomainError::new(
                ErrorCode::FILE_PATH_MUST_IDENTIFY_FILE,
                "File path must identify a file",
                400,
                false,
            )
            .into());
        }
        Ok(identity)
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

    async fn capture(&self, request: WorkflowCaptureRequest) -> ExecutorResult<CapturedSources> {
        let root_path = self.resolve_root(&request).await?;
        let mut bundle = WorkflowBundle {
            run_defaults: None,
            entry: request.entry,
            semantics_version: garcon_contract::workflows::WorkflowSemanticsVersion::Monty,
            files: BTreeMap::new(),
        };
        let captured = self.read(&root_path, request.files, &mut bundle).await?;
        self.confirm(&root_path, &captured).await?;
        Ok(CapturedSources {
            executor_id: request.executor_id,
            root_path,
            bundle,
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
        root: &str,
        files: Vec<WorkflowCaptureFile>,
        bundle: &mut WorkflowBundle,
    ) -> ExecutorResult<Vec<WorkflowCapturedFile>> {
        let mut captured = Vec::with_capacity(files.len());
        let mut revisions = BTreeSet::new();
        let known_bytes: usize = files
            .iter()
            .map(|file| {
                file.path.len()
                    + file
                        .buffer
                        .as_ref()
                        .map_or(0, |buffer| buffer.content.len())
            })
            .sum();
        let mut remaining = WORKFLOW_MAX_BUNDLE_BYTES
            .checked_sub(known_bytes)
            .ok_or_else(too_large)?;
        for WorkflowCaptureFile {
            path,
            expected_revision,
            buffer,
        } in files
        {
            let (revision, content, origin) = match (buffer, expected_revision) {
                (None, expected) => {
                    let read = self
                        .files
                        .read_bounded(
                            ExecutionFileReadRequest {
                                target: self.target(&path),
                                max_bytes: Some(remaining),
                            },
                            self.options(),
                        )
                        .await
                        .map_err(|error| {
                            if as_domain_error(error.as_ref())
                                .is_some_and(|e| e.code == ErrorCode::FILE_TOO_LARGE)
                            {
                                too_large()
                            } else {
                                error
                            }
                        })?;
                    remaining = remaining
                        .checked_sub(read.bytes.len())
                        .ok_or_else(too_large)?;
                    if expected.is_some_and(|expected| expected != read.revision) {
                        return Err(revision_conflict(&path));
                    }
                    let content = String::from_utf8(read.bytes).map_err(|_| not_utf8(&path))?;
                    (read.revision, content, WorkflowCaptureOrigin::File)
                }
                (Some(buffer), Some(revision)) => {
                    let document = &buffer.identity;
                    let document_root = &document.canonical_file_root_path;
                    if !is_canonical_executor_path(document_root)
                        || format!(
                            "{}/{}",
                            document_root.trim_end_matches('/'),
                            document.normalized_relative_path
                        ) != format!("{}/{path}", root.trim_end_matches('/'))
                    {
                        return Err(buffer_mismatch(&path));
                    }
                    if self.revision(self.target(&path)).await? != revision {
                        return Err(revision_conflict(&path));
                    }
                    (revision, buffer.content, WorkflowCaptureOrigin::Buffer)
                }
                (Some(_), None) => return Err(revision_conflict(&path)),
            };
            if !revisions.insert(revision.clone()) {
                return Err(duplicate(&path));
            }
            bundle.files.insert(path.clone(), content);
            captured.push(WorkflowCapturedFile {
                path,
                revision,
                origin,
            });
        }
        Ok(captured)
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
        format!("Cannot distinguish {path:?} from another source with the same file revision"),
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
