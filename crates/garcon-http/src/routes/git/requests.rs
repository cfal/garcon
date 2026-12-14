use garcon_contract::{
    error_codes::ErrorCode,
    git::{
        BranchOptions, CheckoutOptions, CommitIndexOptions, CommitOptions, ConflictAcceptOptions,
        CreateWorktreeOptions, FileOptions, GIT_DIFF_LIMITS, GIT_REVIEW_DOCUMENT_LIMITS,
        GitCommitSnapshotOptions, GitConflictSide, GitHistoryCommitListOptions, GitMethod,
        GitRefKind, GitRequests, GitReviewBodyPurpose, GitStageMode, ProjectOptions, PushOptions,
        RemoveWorktreeOptions, RevertCommitOptions, StagePathsOptions, StashCreateOptions,
        StashRefOptions,
    },
    git_error::{GitServiceError, GitServiceErrorCode},
    git_execution::{
        ExecutionGitRequests, ExecutionGitReviewDocumentFileBodiesOptions, GIT_MAX_REQUEST_BYTES,
        GitReviewDocumentRef,
    },
    git_request_validation::{is_git_document_ref, validate_git_request},
    request_json::RequestJson,
};
use garcon_interface::domain_error::DomainError;
use garcon_js::json::{clone_value, drop_value, is_truthy, stringify};
use serde::{
    Deserialize, Deserializer,
    de::{DeserializeOwned, IgnoredAny},
};
use serde_json::Value;
use url::Url;

use super::request_fields::{
    GitInputError, allowed_fields, number_in_range, read_executor_id, validate_field_shapes,
    validate_fields,
};
use crate::{
    json_route::{InvalidRequestBody, deserialize_request, read_json_body},
    listener::HttpRequest,
};

const QUERY_ON_BODY_ROUTE: &str = "Git body-routed requests do not accept query parameters";
const TOO_LARGE: &str = "Git request is too large. Select fewer paths.";
const EMPTY_TEXT: &str = "a required text field is empty";
const NO_FILES: &str = "files must name at least one file";
const CHECKOUT_WITHOUT_REF: &str = "a checkout needs a non-empty ref or branch";
const CHECKOUT_REF_TYPE: &str = "ref and branch must be strings when supplied";
const BRANCH_BASE_REF_TYPE: &str = "baseRef must be a string when supplied";
const STASH_MESSAGE_TYPE: &str = "message must be a string when supplied";
const PUSH_REMOTE_TYPE: &str = "remote and remoteBranch must be strings when supplied";

pub(super) type TypedRead = fn(&Value) -> Result<ExecutionGitRequests, GitInputError>;

pub(super) fn typed_reader(method: GitMethod) -> Option<TypedRead> {
    use GitMethod::*;
    let reader: TypedRead = match method {
        InitialCommit => |body| read_as::<ProjectBody, _>(body, GitRequests::InitialCommit),
        Fetch => |body| read_as::<ProjectBody, _>(body, GitRequests::Fetch),
        Pull => |body| read_as::<ProjectBody, _>(body, GitRequests::Pull),
        GetWorkingTreeFingerprint => {
            |body| read_as::<ProjectBody, _>(body, GitRequests::GetWorkingTreeFingerprint)
        }
        GetQuickSummary => |body| read_as::<ProjectBody, _>(body, GitRequests::GetQuickSummary),
        CreateWorktree => read_create_worktree,
        RemoveWorktree => read_remove_worktree,
        CommitIndex => read_commit_index,
        StagePaths => read_stage_paths,
        GetReviewDocumentFileBodies => read_review_files,
        GetHistoryCommits => read_history_commits,
        GetCommitSnapshot => read_commit_snapshot,
        Commit => |body| read_as::<CommitBody, _>(body, GitRequests::Commit),
        Checkout => |body| read_as::<CheckoutBody, _>(body, GitRequests::Checkout),
        CreateBranch => |body| read_as::<CreateBranchBody, _>(body, GitRequests::CreateBranch),
        Push => |body| read_as::<PushBody, _>(body, GitRequests::Push),
        Discard => |body| read_as::<FileBody, _>(body, GitRequests::Discard),
        DeleteUntracked => |body| read_as::<FileBody, _>(body, GitRequests::DeleteUntracked),
        MarkConflictResolved => {
            |body| read_as::<FileBody, _>(body, GitRequests::MarkConflictResolved)
        }
        AcceptConflictSide => {
            |body| read_as::<ConflictAcceptBody, _>(body, GitRequests::AcceptConflictSide)
        }
        CreateStash => |body| read_as::<StashCreateBody, _>(body, GitRequests::CreateStash),
        ApplyStash => |body| read_as::<StashRefBody, _>(body, GitRequests::ApplyStash),
        PopStash => |body| read_as::<StashRefBody, _>(body, GitRequests::PopStash),
        DropStash => |body| read_as::<StashRefBody, _>(body, GitRequests::DropStash),
        RevertCommit => |body| read_as::<RevertCommitBody, _>(body, GitRequests::RevertCommit),
        _ => return None,
    };
    Some(reader)
}

pub(super) async fn read_typed_input(
    read: TypedRead,
    method: GitMethod,
    request: HttpRequest,
    url: &Url,
) -> Result<(String, ExecutionGitRequests), GitInputError> {
    let body = read_json_body(request)
        .await
        .map_err(GitInputError::BodyRead)?;
    let result = if url.query().is_some_and(|query| !query.is_empty()) {
        Err(invalid(QUERY_ON_BODY_ROUTE))
    } else {
        typed_input(read, method, &body)
    };
    drop_value(body);
    result
}

fn typed_input(
    read: TypedRead,
    method: GitMethod,
    body: &Value,
) -> Result<(String, ExecutionGitRequests), GitInputError> {
    let executor_id = if matches!(
        method,
        GitMethod::CommitIndex
            | GitMethod::CreateWorktree
            | GitMethod::RemoveWorktree
            | GitMethod::StagePaths
            | GitMethod::GetReviewDocumentFileBodies
            | GitMethod::GetHistoryCommits
            | GitMethod::GetCommitSnapshot
    ) {
        validate_fields(method, body, &[])?
    } else {
        if stringify(body).len() > GIT_MAX_REQUEST_BYTES {
            return Err(GitServiceError::new(
                GitServiceErrorCode::GIT_REQUEST_TOO_LARGE,
                TOO_LARGE,
            )
            .into());
        }
        let fields = allowed_fields(method, body, &[])?;
        let executor_id = read_executor_id(fields)?;
        validate_field_shapes(fields)?;
        executor_id
    };
    let call = read(body)?;
    let payload =
        serde_json::to_value(&call).map_err(|error| GitInputError::Failure(error.into()))?;
    validate_git_request(call.method(), &payload["request"])?;
    Ok((executor_id, call))
}

fn read_as<B: DeserializeOwned, T: TryFrom<B, Error = InvalidGitRequest>>(
    body: &Value,
    call: fn(T) -> ExecutionGitRequests,
) -> Result<ExecutionGitRequests, GitInputError> {
    let parsed: B =
        deserialize_request(body, ErrorCode::VALIDATION_FAILED.as_str()).map_err(refused)?;
    let request = T::try_from(parsed).map_err(|error| match error {
        InvalidGitRequest::Required(message) => invalid_required(message),
        InvalidGitRequest::OptionalText(message) => invalid(message),
    })?;
    Ok(call(request))
}

fn refused(refusal: InvalidRequestBody) -> GitInputError {
    if refusal.is_unsupported_shape() {
        GitInputError::Failure(refusal.into())
    } else {
        invalid_required(refusal.message())
    }
}

fn invalid_required(message: &str) -> GitInputError {
    GitInputError::Failure(DomainError::new_validation(message).into())
}

fn invalid(message: &str) -> GitInputError {
    GitServiceError::new(GitServiceErrorCode::GIT_INVALID_INPUT, message).into()
}

#[derive(Debug, thiserror::Error)]
enum InvalidGitRequest {
    #[error("{0}")]
    Required(&'static str),
    #[error("{0}")]
    OptionalText(&'static str),
}

#[derive(Default)]
enum OptionalText {
    #[default]
    Absent,
    Null,
    Text(String),
    WrongKind,
}

impl<'de> Deserialize<'de> for OptionalText {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let input = RequestJson::deserialize(deserializer)?;
        Ok(match input.as_value() {
            Value::Null => Self::Null,
            Value::String(text) => Self::Text(text.clone()),
            _ => Self::WrongKind,
        })
    }
}

impl OptionalText {
    fn non_empty(&self) -> Option<&str> {
        match self {
            Self::Text(text) if !text.is_empty() => Some(text),
            _ => None,
        }
    }

    fn into_text(self, invalid: &'static str) -> Result<Option<String>, InvalidGitRequest> {
        match self {
            Self::Text(text) => Ok(Some(text)),
            Self::Absent | Self::Null => Ok(None),
            Self::WrongKind => Err(InvalidGitRequest::OptionalText(invalid)),
        }
    }

    fn push_destination(self) -> Result<Option<String>, InvalidGitRequest> {
        if matches!(self, Self::Null) {
            return Err(InvalidGitRequest::OptionalText(PUSH_REMOTE_TYPE));
        }
        self.into_text(PUSH_REMOTE_TYPE)
    }
}

fn non_null<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(try_from = "String")]
struct RequiredText(String);

impl TryFrom<String> for RequiredText {
    type Error = InvalidGitRequest;

    fn try_from(text: String) -> Result<Self, InvalidGitRequest> {
        if text.is_empty() {
            Err(InvalidGitRequest::Required(EMPTY_TEXT))
        } else {
            Ok(Self(text))
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProjectBody {
    project: RequiredText,
    #[serde(default, rename = "executorId")]
    _executor_id: Option<IgnoredAny>,
}

impl TryFrom<ProjectBody> for ProjectOptions {
    type Error = InvalidGitRequest;

    fn try_from(body: ProjectBody) -> Result<Self, InvalidGitRequest> {
        Ok(Self {
            project_path: body.project.0,
        })
    }
}

fn required_body<T: DeserializeOwned>(
    body: &Value,
    missing: &'static str,
) -> Result<T, GitInputError> {
    deserialize_request(body, ErrorCode::VALIDATION_FAILED.as_str()).map_err(|error| {
        if error.is_unsupported_shape() {
            GitInputError::Failure(error.into())
        } else {
            GitInputError::Validation(missing)
        }
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CommitSnapshotBody {
    project: RequiredText,
    commit: RequiredText,
    #[serde(default)]
    parent: OptionalText,
    context: Option<RequestJson>,
    body_candidate_count: Option<RequestJson>,
    #[serde(default, rename = "executorId")]
    _executor_id: Option<IgnoredAny>,
}

fn read_commit_snapshot(body: &Value) -> Result<ExecutionGitRequests, GitInputError> {
    let input: CommitSnapshotBody =
        required_body(body, "Missing required parameters: project and commit.")?;
    let count = |value: Option<RequestJson>, default, min, max: usize| {
        number_in_range(
            value.as_ref().map_or(&Value::Null, RequestJson::as_value),
            default,
            min,
            max as u32,
        )
        .and_then(|n| u8::try_from(n).ok())
        .ok_or(GitInputError::Validation(
            "Invalid commit snapshot parameters.",
        ))
    };
    Ok(GitRequests::GetCommitSnapshot(GitCommitSnapshotOptions {
        project_path: input.project.0,
        commit: input.commit.0,
        parent: input.parent.non_empty().map(str::to_owned).into(),
        context: Some(count(
            input.context,
            5,
            0,
            GIT_DIFF_LIMITS.max_context_lines,
        )?),
        body_candidate_count: Some(count(
            input.body_candidate_count,
            8,
            1,
            GIT_REVIEW_DOCUMENT_LIMITS.max_body_batch_files,
        )?),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryCommitsBody {
    project: RequiredText,
    #[serde(default, rename = "ref")]
    reference: OptionalText,
    limit: Option<RequestJson>,
    offset: Option<RequestJson>,
    #[serde(default, rename = "executorId")]
    _executor_id: Option<IgnoredAny>,
}

fn read_history_commits(body: &Value) -> Result<ExecutionGitRequests, GitInputError> {
    let input: HistoryCommitsBody = required_body(body, "Missing required parameter: project.")?;
    let page = |value: Option<RequestJson>, default, min, max| {
        number_in_range(
            value.as_ref().map_or(&Value::Null, RequestJson::as_value),
            default,
            min,
            max,
        )
        .ok_or(GitInputError::Validation(
            "Invalid history pagination parameters.",
        ))
    };
    Ok(GitRequests::GetHistoryCommits(
        GitHistoryCommitListOptions {
            project_path: input.project.0,
            reference: Some(input.reference.non_empty().unwrap_or("HEAD").to_owned()),
            limit: Some(page(input.limit, 50, 1, 200)?),
            offset: Some(page(input.offset, 0, 0, 100_000)?),
        },
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewFilesBody {
    project: RequiredText,
    document: GitReviewDocumentRef,
    files: Vec<RequiredText>,
    purpose: GitReviewBodyPurpose,
    #[serde(default, rename = "executorId")]
    _executor_id: Option<IgnoredAny>,
}

fn read_review_files(body: &Value) -> Result<ExecutionGitRequests, GitInputError> {
    const INVALID: &str = "Missing or invalid parameters: project, document, files, and purpose.";
    let input: ReviewFilesBody = required_body(body, INVALID)?;
    if input.files.is_empty() || !is_git_document_ref(&body["document"]) {
        return Err(GitInputError::Validation(INVALID));
    }
    let maximum = GIT_REVIEW_DOCUMENT_LIMITS.max_body_batch_files;
    if input.files.len() > maximum {
        return Err(GitInputError::Message(format!(
            "Too many files. Maximum is {maximum}."
        )));
    }
    Ok(GitRequests::GetReviewDocumentFileBodies(
        ExecutionGitReviewDocumentFileBodiesOptions {
            project_path: input.project.0,
            document: input.document,
            files: input.files.into_iter().map(|file| file.0).collect(),
            purpose: input.purpose,
        },
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StagePathsBody {
    project: RequiredText,
    paths: Vec<RequiredText>,
    mode: GitStageMode,
    #[serde(default, rename = "executorId")]
    _executor_id: Option<IgnoredAny>,
}

fn read_stage_paths(body: &Value) -> Result<ExecutionGitRequests, GitInputError> {
    const INVALID_PATHS: &str = "Invalid paths. Expected a non-empty array of non-empty strings.";
    let input = deserialize_request::<StagePathsBody>(body, ErrorCode::VALIDATION_FAILED.as_str())
        .map_err(|error| {
            if error.is_unsupported_shape() {
                return GitInputError::Failure(error.into());
            }
            if body["project"].as_str().is_none_or(str::is_empty)
                || body.get("paths").is_none()
                || !is_truthy(&body["mode"])
            {
                return GitInputError::Validation(
                    "Missing required parameters: project, paths, and mode.",
                );
            }
            if body["paths"].as_array().is_none_or(|paths| {
                paths.is_empty()
                    || paths
                        .iter()
                        .any(|path| path.as_str().is_none_or(str::is_empty))
            }) {
                return GitInputError::Validation(INVALID_PATHS);
            }
            GitInputError::Validation("Invalid mode. Expected one of: stage, unstage.")
        })?;
    if input.paths.is_empty() {
        return Err(GitInputError::Validation(INVALID_PATHS));
    }
    if input.paths.iter().any(|path| path.0.contains('\0')) {
        return Err(GitInputError::Validation(
            "Invalid paths. Pathspecs cannot contain NUL bytes.",
        ));
    }
    Ok(GitRequests::StagePaths(StagePathsOptions {
        project_path: input.project.0,
        paths: input.paths.into_iter().map(|path| path.0).collect(),
        mode: input.mode,
    }))
}

const MISSING_WORKTREE: &str = "Missing required parameters: project and worktreePath.";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateWorktreeBody {
    project: RequiredText,
    worktree_path: RequiredText,
    #[serde(default)]
    branch: OptionalText,
    #[serde(default)]
    new_branch: OptionalText,
    #[serde(default)]
    base_ref: OptionalText,
    detach: Option<bool>,
    #[serde(default, rename = "executorId")]
    _executor_id: Option<IgnoredAny>,
}

fn read_create_worktree(body: &Value) -> Result<ExecutionGitRequests, GitInputError> {
    let input: CreateWorktreeBody = required_body(body, MISSING_WORKTREE)?;
    let reference = |field| match field {
        OptionalText::Absent => Ok(None),
        OptionalText::Text(text) => Ok(Some(text)),
        OptionalText::Null | OptionalText::WrongKind => {
            let mut payload = clone_value(body);
            if let Some(fields) = payload.as_object_mut() {
                fields.shift_remove("executorId");
                if let Some(project) = fields.shift_remove("project") {
                    fields.insert("projectPath".into(), project);
                }
            }
            let result = validate_git_request(GitMethod::CreateWorktree, &payload);
            drop_value(payload);
            result?;
            Err(invalid("Invalid Git createWorktree request"))
        }
    };
    Ok(GitRequests::CreateWorktree(CreateWorktreeOptions {
        project_path: input.project.0,
        worktree_path: input.worktree_path.0,
        branch: reference(input.branch)?,
        new_branch: reference(input.new_branch)?,
        base_ref: reference(input.base_ref)?,
        detach: input.detach,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RemoveWorktreeBody {
    project: RequiredText,
    worktree_path: RequiredText,
    #[serde(default)]
    force: bool,
    #[serde(default, rename = "executorId")]
    _executor_id: Option<IgnoredAny>,
}

fn read_remove_worktree(body: &Value) -> Result<ExecutionGitRequests, GitInputError> {
    let input: RemoveWorktreeBody = required_body(body, MISSING_WORKTREE)?;
    Ok(GitRequests::RemoveWorktree(RemoveWorktreeOptions {
        project_path: input.project.0,
        worktree_path: input.worktree_path.0,
        force: Some(input.force),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommitIndexBody {
    project: RequiredText,
    message: RequiredText,
    #[serde(default, rename = "executorId")]
    _executor_id: Option<IgnoredAny>,
}

fn read_commit_index(body: &Value) -> Result<ExecutionGitRequests, GitInputError> {
    let input: CommitIndexBody =
        required_body(body, "Missing required parameters: project and message.")?;
    Ok(GitRequests::CommitIndex(CommitIndexOptions {
        project_path: input.project.0,
        message: input.message.0,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CommitBody {
    project: RequiredText,
    #[serde(default, rename = "executorId")]
    _executor_id: Option<IgnoredAny>,
    message: RequiredText,
    files: Vec<RequiredText>,
}

impl TryFrom<CommitBody> for CommitOptions {
    type Error = InvalidGitRequest;

    fn try_from(body: CommitBody) -> Result<Self, InvalidGitRequest> {
        if body.files.is_empty() {
            return Err(InvalidGitRequest::Required(NO_FILES));
        }
        Ok(Self {
            project_path: body.project.0,
            message: body.message.0,
            files: body.files.into_iter().map(|file| file.0).collect(),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CheckoutBody {
    project: RequiredText,
    #[serde(default, rename = "executorId")]
    _executor_id: Option<IgnoredAny>,
    #[serde(default, rename = "ref")]
    reference: OptionalText,
    #[serde(default)]
    branch: OptionalText,
    #[serde(default, deserialize_with = "non_null")]
    ref_kind: Option<GitRefKind>,
}

impl TryFrom<CheckoutBody> for CheckoutOptions {
    type Error = InvalidGitRequest;

    fn try_from(body: CheckoutBody) -> Result<Self, InvalidGitRequest> {
        let reference = body
            .reference
            .non_empty()
            .or_else(|| body.branch.non_empty())
            .ok_or(InvalidGitRequest::Required(CHECKOUT_WITHOUT_REF))?
            .to_owned();
        if matches!(body.reference, OptionalText::WrongKind)
            || matches!(body.branch, OptionalText::WrongKind)
        {
            return Err(InvalidGitRequest::OptionalText(CHECKOUT_REF_TYPE));
        }
        Ok(Self {
            project_path: body.project.0,
            reference,
            ref_kind: body.ref_kind,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateBranchBody {
    project: RequiredText,
    #[serde(default, rename = "executorId")]
    _executor_id: Option<IgnoredAny>,
    branch: RequiredText,
    #[serde(default)]
    base_ref: OptionalText,
}

impl TryFrom<CreateBranchBody> for BranchOptions {
    type Error = InvalidGitRequest;

    fn try_from(body: CreateBranchBody) -> Result<Self, InvalidGitRequest> {
        Ok(Self {
            project_path: body.project.0,
            branch: body.branch.0,
            base_ref: body
                .base_ref
                .into_text(BRANCH_BASE_REF_TYPE)?
                .filter(|base| !base.is_empty()),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PushBody {
    project: RequiredText,
    #[serde(default, rename = "executorId")]
    _executor_id: Option<IgnoredAny>,
    #[serde(default)]
    remote: OptionalText,
    #[serde(default)]
    remote_branch: OptionalText,
}

impl TryFrom<PushBody> for PushOptions {
    type Error = InvalidGitRequest;

    fn try_from(body: PushBody) -> Result<Self, InvalidGitRequest> {
        Ok(Self {
            project_path: body.project.0,
            remote: body.remote.push_destination()?,
            remote_branch: body.remote_branch.push_destination()?,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FileBody {
    project: RequiredText,
    #[serde(default, rename = "executorId")]
    _executor_id: Option<IgnoredAny>,
    file: RequiredText,
}

impl TryFrom<FileBody> for FileOptions {
    type Error = InvalidGitRequest;

    fn try_from(body: FileBody) -> Result<Self, InvalidGitRequest> {
        Ok(Self {
            project_path: body.project.0,
            file: body.file.0,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ConflictAcceptBody {
    project: RequiredText,
    #[serde(default, rename = "executorId")]
    _executor_id: Option<IgnoredAny>,
    file: RequiredText,
    side: GitConflictSide,
}

impl TryFrom<ConflictAcceptBody> for ConflictAcceptOptions {
    type Error = InvalidGitRequest;

    fn try_from(body: ConflictAcceptBody) -> Result<Self, InvalidGitRequest> {
        Ok(Self {
            project_path: body.project.0,
            file: body.file.0,
            side: body.side,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StashCreateBody {
    project: RequiredText,
    #[serde(default, rename = "executorId")]
    _executor_id: Option<IgnoredAny>,
    #[serde(default)]
    message: OptionalText,
    #[serde(default, deserialize_with = "non_null")]
    include_untracked: Option<bool>,
}

impl TryFrom<StashCreateBody> for StashCreateOptions {
    type Error = InvalidGitRequest;

    fn try_from(body: StashCreateBody) -> Result<Self, InvalidGitRequest> {
        Ok(Self {
            project_path: body.project.0,
            message: body.message.into_text(STASH_MESSAGE_TYPE)?,
            include_untracked: Some(body.include_untracked == Some(true)),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StashRefBody {
    project: RequiredText,
    #[serde(default, rename = "executorId")]
    _executor_id: Option<IgnoredAny>,
    stash_ref: RequiredText,
    expected_hash: RequiredText,
}

impl TryFrom<StashRefBody> for StashRefOptions {
    type Error = InvalidGitRequest;

    fn try_from(body: StashRefBody) -> Result<Self, InvalidGitRequest> {
        Ok(Self {
            project_path: body.project.0,
            stash_ref: body.stash_ref.0,
            expected_hash: body.expected_hash.0,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RevertCommitBody {
    project: RequiredText,
    #[serde(default, rename = "executorId")]
    _executor_id: Option<IgnoredAny>,
    commit: RequiredText,
}

impl TryFrom<RevertCommitBody> for RevertCommitOptions {
    type Error = InvalidGitRequest;

    fn try_from(body: RevertCommitBody) -> Result<Self, InvalidGitRequest> {
        Ok(Self {
            project_path: body.project.0,
            commit: body.commit.0,
        })
    }
}

#[cfg(test)]
mod tests;
