//! Revision comparison snapshots and freshness checks.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitDiffFileRequest {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_path: Option<String>,
}

pub type GitComparisonFileRequest = GitDiffFileRequest;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GitComparisonMode {
    Direct,
    MergeBase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GitComparisonRevisionKind {
    Revision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitComparisonRevisionEndpoint {
    pub kind: GitComparisonRevisionKind,
    pub revision: String,
}

pub type GitComparisonFromEndpoint = GitComparisonRevisionEndpoint;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum GitComparisonToEndpoint {
    Revision { revision: String },
    WorkingTree,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitResolvedComparisonRevision {
    pub kind: GitComparisonRevisionKind,
    pub requested_revision: String,
    pub label: String,
    pub hash: String,
    pub short_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum GitResolvedComparisonTo {
    Revision {
        requested_revision: String,
        label: String,
        hash: String,
        short_hash: String,
    },
    WorkingTree {
        label: String,
        branch: String,
        head_hash: Option<String>,
        fingerprint: String,
        short_fingerprint: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GitComparisonEndpointSide {
    From,
    To,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum GitComparisonSnapshotResponse {
    Ready(Box<GitComparisonSnapshotReady>),
    NotFound {
        project: String,
        endpoint: GitComparisonEndpointSide,
        revision: String,
        message: String,
    },
    NoMergeBase {
        project: String,
        from: GitResolvedComparisonRevision,
        to: GitResolvedComparisonRevision,
        message: String,
    },
    WorkingTreeChanging {
        project: String,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitComparisonSnapshotReady {
    pub project: String,
    pub repo_root: String,
    pub document_id: String,
    pub mode: GitComparisonMode,
    pub from: GitResolvedComparisonRevision,
    pub to: GitResolvedComparisonTo,
    pub effective_from_hash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge_base_hash: Option<String>,
    pub files: Vec<GitCommitFileSummary>,
    pub limits: GitReviewDocumentLimits,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collection_limit: Option<GitReviewCollectionLimit>,
    pub first_body_candidates: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitComparisonSnapshotOptions {
    pub project_path: String,
    pub from: GitComparisonFromEndpoint,
    pub to: GitComparisonToEndpoint,
    pub mode: GitComparisonMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_candidate_count: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitComparisonRevisionExpectation {
    pub kind: GitComparisonRevisionKind,
    pub revision: String,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum GitComparisonFreshnessToExpectation {
    Revision { revision: String, hash: String },
    WorkingTree { fingerprint: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitComparisonFreshnessOptions {
    pub project_path: String,
    pub from: GitComparisonRevisionExpectation,
    pub to: GitComparisonFreshnessToExpectation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum GitComparisonFreshnessTo {
    Revision { hash: String },
    WorkingTree { fingerprint: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum GitComparisonFreshnessResponse {
    Ready {
        project: String,
        changed_endpoints: Vec<GitComparisonEndpointSide>,
        from_hash: String,
        to: GitComparisonFreshnessTo,
    },
    NotFound {
        project: String,
        endpoint: GitComparisonEndpointSide,
        revision: String,
        message: String,
    },
}
