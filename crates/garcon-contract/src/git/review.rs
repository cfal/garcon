//! Review document summaries, rendered diff rows and file bodies.

use indexmap::IndexMap;

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GitReviewMode {
    Working,
    Staged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GitChangeKind {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GitStageMode {
    Stage,
    Unstage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GitFileReviewCategory {
    Normal,
    Generated,
    Lockfile,
    Binary,
    Large,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GitReviewBodyState {
    Unloaded,
    Loading,
    Loaded,
    Binary,
    TooLarge,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GitDiffLimitReason {
    PatchTooLarge,
    TooManyRows,
    LineTooLong,
    Binary,
    UnsupportedFileKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GitReviewLimitReason {
    CollectionTooManyFiles,
    CollectionTooManyRows,
    CollectionTooManyBytes,
    FileTooManyRows,
    FileTooManyBytes,
    LineTooLong,
    Binary,
    UnsupportedFileKind,
    GitTimeout,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitReviewCollectionLimit {
    pub reason: GitReviewLimitReason,
    pub message: String,
    pub visible_files: Number,
    pub total_files_known: Number,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitReviewFileSummary {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_path: Option<String>,
    pub index_status: String,
    pub work_tree_status: String,
    pub category: GitFileReviewCategory,
    pub additions: JsSafeU64,
    pub deletions: JsSafeU64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stats_known: Option<bool>,
    pub estimated_rows: Number,
    pub body_state: GitReviewBodyState,
    pub body_fingerprint: String,
    pub is_generated: bool,
    pub is_binary: bool,
    pub is_too_large: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_reason: Option<GitReviewLimitReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitReviewDocumentSummary {
    pub document_id: String,
    pub project: String,
    pub mode: GitReviewMode,
    pub context: Number,
    pub files: Vec<GitReviewFileSummary>,
    pub limits: GitReviewDocumentLimits,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collection_limit: Option<GitReviewCollectionLimit>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitReviewFilePatchBody {
    pub path: String,
    pub body_fingerprint: String,
    pub body_state: GitReviewBodyState,
    pub category: GitFileReviewCategory,
    pub is_binary: bool,
    pub is_too_large: bool,
    pub rendered_row_count: Number,
    pub patch_bytes: Number,
    pub patch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_reason: Option<GitReviewLimitReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub patch_digest: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GitRenderedDiffRowKind {
    Hunk,
    Context,
    Add,
    Del,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitRenderedDiffRow {
    pub key: String,
    pub kind: GitRenderedDiffRowKind,
    pub hunk_index: Number,
    pub hunk_id: String,
    pub before_line: Option<Number>,
    pub after_line: Option<Number>,
    pub text: String,
    pub diff_line_index: Number,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitRenderedHunk {
    pub id: String,
    pub header: String,
    pub old_start: Number,
    pub old_lines: Number,
    pub new_start: Number,
    pub new_lines: Number,
    pub row_start_index: Number,
    pub row_end_index: Number,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GitReviewBodyPurpose {
    Visible,
    Prefetch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitReviewDocumentFileBodiesOptions {
    pub project_path: String,
    pub document_id: String,
    pub files: Vec<String>,
    pub purpose: GitReviewBodyPurpose,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum GitReviewDocumentFileBodiesResponse {
    Ready {
        document_id: String,
        files: IndexMap<String, GitReviewFilePatchBody>,
        errors: IndexMap<String, String>,
        deferred_files: Vec<String>,
    },
    Stale {
        document_id: String,
        changed_paths: Vec<String>,
        message: String,
    },
    DocumentExpired {
        document_id: String,
        message: String,
    },
}
