//! Browser Git calls use the same service for Local and remote repositories.

mod generation;
mod generation_selection;
mod generation_text;
mod request_fields;
mod review;

use std::rc::Rc;

use garcon_contract::{
    git::{GIT_REF_RESULT_LIMITS, GitMethod, GitRequests},
    git_error::{GitServiceError, GitServiceErrorCode},
    git_execution::{
        ExecutionGitRequests, ExecutionGitResult, GIT_OPERATION_TIMEOUT_MS, is_git_mutation,
    },
    git_refs::parse_git_ref_sort,
    git_request_validation::validate_git_request,
};
use garcon_execution::executor_manager::ExecutorManager;
use garcon_interface::resources::ExecutorCallOptions;
use http::{Method, StatusCode};
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    compose_routes::RouteMap,
    http_route_types::{Route, RouteResult},
    json_route::json_response,
};

use super::git_http_error::git_route_failure;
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
                let input = match read_input(method, query, request, &url).await {
                    Ok(input) => input,
                    Err(error) => return error.response(),
                };
                match match_request(method, &input.fields) {
                    Ok(call) => dispatch(&input.executor_id, &signal, call)
                        .await
                        .or_else(|error| git_route_failure(error.as_ref())),
                    Err(error) => error.response(),
                }
            }
        });
        (format!("/api/v1/git/{path}"), [(http, route)].into())
    })
    .collect()
}

#[cfg(test)]
mod comparison_tests;
#[cfg(test)]
mod workbench_tests;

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
        timeout_ms: Some(budget_ms.min(GIT_OPERATION_TIMEOUT_MS as f64)),
        ..Default::default()
    });
    let call = match call {
        GitRequests::GetWorkbenchSnapshot(input) => {
            let result = service.get_workbench_snapshot(input, options).await?;
            let trace = review::WorkbenchTrace::snapshot(&result.result);
            return scoped_json(executor_id, method, result, started, Some(trace));
        }
        GitRequests::GetWorkingTreeFingerprint(input) => {
            let result = service.get_working_tree_fingerprint(input, options).await?;
            let trace = review::WorkbenchTrace::fingerprint(&result.result);
            return scoped_json(executor_id, method, result, started, Some(trace));
        }
        call => call,
    };
    macro_rules! dispatch {
        ($($variant:ident => $method:ident),+ $(,)?) => {
            match call {
                $(GitRequests::$variant(input) => scoped_json(executor_id, method, service.$method(input, options).await?, started, None),)+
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
        GetGraph => get_graph,
        GetHistoryCommits => get_history_commits, GetCommitSnapshot => get_commit_snapshot,
        GetQuickSummary => get_quick_summary, GetReviewDocumentFileBodies => get_review_document_file_bodies,
        StageSelection => stage_selection, StageHunk => stage_hunk,
        GetComparisonSnapshot => get_comparison_snapshot, GetComparisonFreshness => get_comparison_freshness,
    )
}

fn scoped_json(
    executor_id: &str,
    method: GitMethod,
    mut result: ExecutionGitResult<impl Serialize>,
    started: std::time::Instant,
    workbench: Option<review::WorkbenchTrace>,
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
    if review::traces(method) {
        return review::trace_response(method, &result, diagnostics, started, workbench);
    }
    Ok(json_response(StatusCode::OK, &result)?)
}
