mod generation;
mod generation_selection;
mod generation_text;
mod request_fields;
mod requests;
mod review;

use std::{error::Error, rc::Rc};

use garcon_base::{domain_error::as_domain_error, http_error::status_code};
use garcon_contract::{
    git::{GIT_REF_RESULT_LIMITS, GitMethod, GitRequests},
    git_error::{GitServiceError, GitServiceErrorCode},
    git_execution::{
        ExecutionGitRequests, ExecutionGitResult, GIT_OPERATION_TIMEOUT_MS, is_git_mutation,
    },
    git_refs::parse_git_ref_sort,
    git_request_validation::validate_git_request,
};
use garcon_interface::{
    errors::executor_disconnect::as_agent_call_error, resources::ExecutorCallOptions,
};
use garcon_remote_client::executor_manager::ExecutorManager;
use http::{Method, StatusCode};
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
    listener::HttpRequest,
    route_error::RouteError,
};

pub use generation::{GitGenerationRoutes, create_git_generation_routes};
use request_fields::{GitInputError, number_in_range, read_input};

pub fn create_git_routes(executors: Rc<ExecutorManager>, budget_ms: f64) -> RouteMap<Route> {
    create_git_routes_with(async move |executor_id, signal, call| {
        dispatch(&executors, executor_id, signal, call, budget_ms).await
    })
}

fn create_git_routes_with(
    dispatch: impl AsyncFn(&str, &CancellationToken, ExecutionGitRequests) -> RouteResult + 'static,
) -> RouteMap<Route> {
    use GitMethod::*;
    let dispatch = Rc::new(dispatch);
    [
        ("status", Method::GET, GetStatus),
        ("initial-commit", Method::POST, InitialCommit),
        ("commit", Method::POST, Commit),
        ("branches", Method::GET, GetBranches),
        ("refs", Method::GET, GetRefs),
        ("checkout", Method::POST, Checkout),
        ("create-branch", Method::POST, CreateBranch),
        ("remote-status", Method::GET, GetRemoteStatus),
        ("remotes", Method::GET, GetRemotes),
        ("fetch", Method::POST, Fetch),
        ("pull", Method::POST, Pull),
        ("push", Method::POST, Push),
        ("discard", Method::POST, Discard),
        ("delete-untracked", Method::POST, DeleteUntracked),
        ("worktrees", Method::GET, GetWorktrees),
        ("targets", Method::GET, GetTargetCandidates),
        ("worktrees/create", Method::POST, CreateWorktree),
        ("worktrees/remove", Method::POST, RemoveWorktree),
        ("commit-index", Method::POST, CommitIndex),
        ("stage-paths", Method::POST, StagePaths),
        ("revert-commit", Method::POST, RevertCommit),
        ("conflicts", Method::GET, GetConflicts),
        ("conflict-details", Method::GET, GetConflictDetails),
        ("conflict/accept", Method::POST, AcceptConflictSide),
        ("conflict/resolve", Method::POST, MarkConflictResolved),
        ("stashes", Method::GET, GetStashes),
        ("stash/create", Method::POST, CreateStash),
        ("stash/apply", Method::POST, ApplyStash),
        ("stash/pop", Method::POST, PopStash),
        ("stash/drop", Method::POST, DropStash),
        ("file-history", Method::GET, GetFileHistory),
        ("blame", Method::GET, GetBlame),
        ("graph", Method::GET, GetGraph),
        ("history/commits", Method::POST, GetHistoryCommits),
        ("history/commit/snapshot", Method::POST, GetCommitSnapshot),
        ("workbench/snapshot", Method::POST, GetWorkbenchSnapshot),
        (
            "working-tree/fingerprint",
            Method::POST,
            GetWorkingTreeFingerprint,
        ),
        ("quick-summary", Method::POST, GetQuickSummary),
        (
            "review-documents/files",
            Method::POST,
            GetReviewDocumentFileBodies,
        ),
        ("stage-selection", Method::POST, StageSelection),
        ("stage-hunk", Method::POST, StageHunk),
        ("comparisons/snapshot", Method::POST, GetComparisonSnapshot),
        (
            "comparisons/freshness",
            Method::POST,
            GetComparisonFreshness,
        ),
    ]
    .into_iter()
    .map(|(path, http, method)| {
        let dispatch = dispatch.clone();
        let query = http == Method::GET;
        let route = Route::new(Default::default(), move |request, url, _| {
            let dispatch = dispatch.clone();
            async move {
                let signal = request.body().cancellation().clone();
                let input = match requests::typed_reader(method) {
                    Some(read) => requests::read_typed_input(read, method, request, &url).await,
                    None => read_legacy_input(method, query, request, &url).await,
                };
                match input {
                    Ok((executor_id, call)) => dispatch(&executor_id, &signal, call)
                        .await
                        .or_else(|error| route_failure(error).into_response()),
                    Err(error) => error.response(),
                }
            }
        });
        let route = if is_git_mutation(method) {
            route.workspace_mutation()
        } else {
            route
        };
        (format!("/api/v1/git/{path}"), [(http, route)].into())
    })
    .collect()
}

pub(super) fn route_failure(error: Box<dyn Error>) -> RouteError {
    if let Some(error) = error.downcast_ref::<GitServiceError>() {
        return RouteError::envelope(
            status_code(error.status),
            error.code.as_str(),
            error.message.clone(),
            false,
        );
    }
    if as_agent_call_error(error.as_ref()).is_some() || as_domain_error(error.as_ref()).is_some() {
        return RouteError::reported(error);
    }
    RouteError::envelope(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL_ERROR",
        "Internal server error",
        false,
    )
}

#[cfg(test)]
mod comparison_tests;
#[cfg(test)]
mod route_failure_tests;
#[cfg(test)]
mod workbench_tests;

async fn read_legacy_input(
    method: GitMethod,
    query: bool,
    request: HttpRequest,
    url: &Url,
) -> Result<(String, ExecutionGitRequests), GitInputError> {
    let input = read_input(method, query, request, url).await?;
    Ok((input.executor_id, match_request(method, &input.fields)?))
}

fn match_request(
    method: GitMethod,
    fields: &Map<String, Value>,
) -> Result<ExecutionGitRequests, GitInputError> {
    use GitMethod::*;
    let field = |key: &str| fields.get(key).unwrap_or(&Value::Null);
    let text = |key| field(key).as_str().filter(|text| !text.is_empty());
    let required = |key, message| text(key).ok_or(GitInputError::Validation(message));
    let project_message = match method {
        Commit => "Missing required parameters: project, message, and files.",
        Checkout => "Missing required parameters: project and ref.",
        CreateBranch => "Missing required parameters: project and branch.",
        Discard | DeleteUntracked | GetConflictDetails | MarkConflictResolved | GetFileHistory
        | GetBlame => "Missing required parameters: project and file.",
        AcceptConflictSide => "Missing or invalid parameters: project, file, and side.",
        ApplyStash | PopStash | DropStash => {
            "Missing required parameters: project, stashRef, and expectedHash."
        }
        RevertCommit | GetCommitSnapshot => "Missing required parameters: project and commit.",
        CreateWorktree | RemoveWorktree => "Missing required parameters: project and worktreePath.",
        CommitIndex => "Missing required parameters: project and message.",
        StagePaths => "Missing required parameters: project, paths, and mode.",
        StageSelection => {
            "Missing required parameters: project, file, mode, and selection.lineIndices."
        }
        StageHunk => "Missing required parameters: project, file, mode, and hunkIndex.",
        GetReviewDocumentFileBodies => {
            "Missing or invalid parameters: project, document, files, and purpose."
        }
        GetComparisonSnapshot => "Missing or invalid comparison endpoints, project, or mode.",
        GetComparisonFreshness => "Missing or invalid comparison freshness identities or project.",
        _ => "Missing required parameter: project.",
    };
    let project = required("project", project_message)?;
    let mut request = Map::from_iter([("projectPath".into(), json!(project))]);
    let mut put = |key: &str, value: Value| {
        request.insert(key.into(), value);
    };
    match method {
        GetRefs => {
            let limits = GIT_REF_RESULT_LIMITS;
            let limit =
                number_in_range(field("limit"), limits.default as u32, 1, limits.max as u32)
                    .ok_or_else(|| {
                        GitInputError::Message(format!(
                            "Invalid limit. Expected an integer between 1 and {}.",
                            limits.max
                        ))
                    })?;
            let sort = parse_git_ref_sort(field("sort"), field("direction")).ok_or(
                GitInputError::Validation(
                    "Invalid ref sort. Expected sort=name|updated and direction=asc|desc together.",
                ),
            )?;
            if let Some(query) = fields.get("query") {
                put("query", query.clone());
            }
            put("limit", json!(limit));
            put("sort", json!(sort));
        }
        Commit => {
            let message = required("message", project_message)?;
            let files = field("files")
                .as_array()
                .filter(|files| {
                    !files.is_empty()
                        && files
                            .iter()
                            .all(|file| file.as_str().is_some_and(|s| !s.is_empty()))
                })
                .ok_or(GitInputError::Validation(project_message))?;
            put("message", json!(message));
            put("files", json!(files));
        }
        Checkout => {
            let reference = text("ref")
                .or_else(|| text("branch"))
                .ok_or(GitInputError::Validation(project_message))?;
            put("ref", json!(reference));
            if let Some(kind) = fields.get("refKind") {
                put("refKind", kind.clone());
            }
        }
        CreateBranch => {
            put("branch", json!(required("branch", project_message)?));
            if let Some(base) = text("baseRef") {
                put("baseRef", json!(base));
            }
        }
        Discard | DeleteUntracked | GetConflictDetails | MarkConflictResolved
        | AcceptConflictSide | GetFileHistory | GetBlame => {
            put("file", json!(required("file", project_message)?));
            if method == AcceptConflictSide {
                let side = field("side")
                    .as_str()
                    .filter(|s| matches!(*s, "ours" | "theirs"))
                    .ok_or(GitInputError::Validation(project_message))?;
                put("side", json!(side));
            }
            if matches!(method, GetFileHistory | GetBlame) {
                let (default, max) = if method == GetBlame {
                    (2000, 2000)
                } else {
                    (50, 200)
                };
                put("limit", json!(read_limit(field("limit"), default, max)?));
                if method == GetBlame {
                    put("ref", json!(text("ref").unwrap_or("HEAD")));
                }
            }
        }
        GetGraph => put("limit", json!(read_limit(field("limit"), 200, 500)?)),
        CreateStash => {
            if let Some(message) = field("message").as_str() {
                put("message", json!(message));
            }
            put(
                "includeUntracked",
                json!(field("includeUntracked").as_bool() == Some(true)),
            );
        }
        ApplyStash | PopStash | DropStash => {
            put("stashRef", json!(required("stashRef", project_message)?));
            put(
                "expectedHash",
                json!(required("expectedHash", project_message)?),
            );
        }
        RevertCommit => put("commit", json!(required("commit", project_message)?)),
        Push => {
            for (key, value) in fields
                .iter()
                .filter(|(key, _)| !matches!(key.as_str(), "project" | "executorId"))
            {
                put(key, value.clone());
            }
        }
        CreateWorktree | RemoveWorktree | CommitIndex | StagePaths => {
            request_fields::worktree_mutation(method, fields, &mut put)?
        }
        GetHistoryCommits
        | GetCommitSnapshot
        | GetWorkbenchSnapshot
        | GetReviewDocumentFileBodies
        | StageSelection
        | StageHunk
        | GetComparisonSnapshot
        | GetComparisonFreshness => review::request_fields(method, fields, &mut put)?,
        _ => {}
    }
    let request = Value::Object(request);
    validate_git_request(method, &request)?;
    serde_json::from_value(json!({ "method": method, "request": request })).map_err(|_| {
        GitServiceError::new(
            GitServiceErrorCode::GIT_INVALID_INPUT,
            format!("Invalid Git {} request", method.as_str()),
        )
        .into()
    })
}

fn read_limit(value: &Value, default: u32, max: u32) -> Result<u32, GitInputError> {
    number_in_range(value, default, 1, max).ok_or_else(|| {
        GitInputError::Message(format!(
            "Invalid limit. Expected an integer between 1 and {max}."
        ))
    })
}

fn operation_timeout_ms(budget_ms: f64) -> f64 {
    budget_ms.min(GIT_OPERATION_TIMEOUT_MS as f64)
}

async fn dispatch(
    executors: &ExecutorManager,
    executor_id: &str,
    signal: &CancellationToken,
    call: ExecutionGitRequests,
    budget_ms: f64,
) -> RouteResult {
    let method = call.method();
    let started = std::time::Instant::now();
    let service = executors
        .require_executor(executor_id)?
        .get_git_service(None)
        .await?;
    let options = Some(ExecutorCallOptions {
        signal: Some(signal.clone()),
        timeout_ms: Some(operation_timeout_ms(budget_ms)),
        ..Default::default()
    });
    macro_rules! dispatch {
        ($($plain:ident => $call:ident),+; $($traced:ident => $trace_call:ident),+ $(,)?) => {
            match call {
                $(GitRequests::$plain(input) => scoped_json(executor_id, method, service.$call(input, options).await?, started, None),)+
                $(GitRequests::$traced(input) => {
                    let result = service.$trace_call(input, options).await?;
                    let trace = review::GitRouteTrace::from(&result.result);
                    scoped_json(executor_id, method, result, started, Some(trace))
                },)+
                _ => Err(GitServiceError::new(GitServiceErrorCode::GIT_INVALID_INPUT, "Invalid Git route operation").into()),
            }
        };
    }
    dispatch!(
        GetStatus => get_status, InitialCommit => initial_commit, Commit => commit,
        GetBranches => get_branches, GetRefs => get_refs, Checkout => checkout,
        CreateBranch => create_branch, GetRemoteStatus => get_remote_status,
        GetRemotes => get_remotes, Fetch => fetch, Pull => pull, Push => push,
        Discard => discard, DeleteUntracked => delete_untracked, GetWorktrees => get_worktrees,
        GetTargetCandidates => get_target_candidates, CreateWorktree => create_worktree,
        RemoveWorktree => remove_worktree, CommitIndex => commit_index, StagePaths => stage_paths,
        RevertCommit => revert_commit, GetConflicts => get_conflicts,
        GetConflictDetails => get_conflict_details, AcceptConflictSide => accept_conflict_side,
        MarkConflictResolved => mark_conflict_resolved, GetStashes => get_stashes,
        CreateStash => create_stash, ApplyStash => apply_stash, PopStash => pop_stash,
        DropStash => drop_stash, GetFileHistory => get_file_history, GetBlame => get_blame,
        GetGraph => get_graph, StageSelection => stage_selection, StageHunk => stage_hunk;
        GetHistoryCommits => get_history_commits, GetCommitSnapshot => get_commit_snapshot,
        GetWorkbenchSnapshot => get_workbench_snapshot, GetWorkingTreeFingerprint => get_working_tree_fingerprint,
        GetQuickSummary => get_quick_summary, GetReviewDocumentFileBodies => get_review_document_file_bodies,
        GetComparisonSnapshot => get_comparison_snapshot, GetComparisonFreshness => get_comparison_freshness,
    )
}

fn scoped_json(
    executor_id: &str,
    method: GitMethod,
    mut result: ExecutionGitResult<impl Serialize>,
    started: std::time::Instant,
    trace: Option<review::GitRouteTrace>,
) -> RouteResult {
    if result.scope.executor_id != executor_id {
        let code = if is_git_mutation(method) {
            GitServiceErrorCode::GIT_MUTATION_OUTCOME_UNKNOWN
        } else {
            GitServiceErrorCode::GIT_INVALID_RESULT
        };
        return Err(GitServiceError::new(code, "Git returned a different executor").into());
    }
    let diagnostics = result.diagnostics.take();
    if let Some(trace) = trace {
        return review::trace_response(&result, diagnostics, started, trace);
    }
    Ok(json_response(StatusCode::OK, &result)?)
}
