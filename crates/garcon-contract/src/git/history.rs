//! Commit history lists, commit details and commit snapshots.

use garcon_js::OptionalNullable;

use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHistoryCommitListOptions {
    pub project_path: String,
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHistoryCommitListResponse {
    pub project: String,
    #[serde(rename = "ref")]
    pub reference: String,
    pub commits: Vec<GitHistoryCommitListItem>,
    pub next_offset: Option<Number>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitHistoryCommitListItem {
    pub hash: String,
    pub short_hash: String,
    pub parents: Vec<String>,
    pub author: String,
    pub author_email: String,
    pub author_date: String,
    pub committer: String,
    pub committer_email: String,
    pub committer_date: String,
    pub subject: String,
    pub refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitCommitDetails {
    pub hash: String,
    pub short_hash: String,
    pub parents: Vec<String>,
    pub author: String,
    pub author_email: String,
    pub author_date: String,
    pub committer: String,
    pub committer_email: String,
    pub committer_date: String,
    pub subject: String,
    pub body: String,
    pub refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitCommitParentOption {
    pub hash: String,
    pub short_hash: String,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GitCommitFileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitCommitFileSummary {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_path: Option<String>,
    pub status: GitCommitFileStatus,
    pub raw_status: String,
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
#[serde(
    tag = "status",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum GitCommitSnapshotResponse {
    Ready(Box<GitCommitSnapshotReady>),
    NotFound {
        project: String,
        commit: String,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitCommitSnapshotReady {
    pub project: String,
    pub document_id: String,
    pub commit: GitCommitDetails,
    pub selected_parent: Option<String>,
    pub parent_options: Vec<GitCommitParentOption>,
    pub files: Vec<GitCommitFileSummary>,
    pub limits: GitReviewDocumentLimits,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collection_limit: Option<GitReviewCollectionLimit>,
    pub first_body_candidates: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitCommitSnapshotOptions {
    pub project_path: String,
    pub commit: String,
    #[serde(default, skip_serializing_if = "OptionalNullable::is_absent")]
    pub parent: OptionalNullable<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_candidate_count: Option<u8>,
}
