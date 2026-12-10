//! Workbench snapshots, working tree fingerprints and quick summaries.

use garcon_js::OptionalNullable;

use super::*;

pub const GIT_WORKING_TREE_FINGERPRINT_VERSION: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GitWorkbenchSource {
    ChatProject,
    Worktree,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitWorkbenchSnapshotTarget {
    pub project_path: String,
    pub repo_root: String,
    pub worktree_path: String,
    pub label: String,
    pub branch: String,
    pub source: GitWorkbenchSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GitWorkbenchTreeStatsState {
    Loaded,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitWorkbenchChangesTree {
    pub root: Vec<TreeNode>,
    pub has_commits: bool,
    pub stats_state: GitWorkbenchTreeStatsState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitWorkbenchSnapshotReady {
    pub project: String,
    pub target: GitWorkbenchSnapshotTarget,
    pub tree: GitWorkbenchChangesTree,
    pub review_summary: GitReviewDocumentSummary,
    pub selected_file: Option<String>,
    pub first_body_candidates: Vec<String>,
    pub snapshot_id: String,
    pub workbench_fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum GitWorkbenchSnapshotResponse {
    Ready(Box<GitWorkbenchSnapshotReady>),
    NotGitRepository {
        project: String,
        target: (),
        tree: (),
        review_summary: (),
        selected_file: (),
        first_body_candidates: [String; 0],
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitWorkbenchSnapshotOptions {
    pub project_path: String,
    pub mode: GitReviewMode,
    pub context: u8,
    #[serde(default, skip_serializing_if = "OptionalNullable::is_absent")]
    pub selected_file: OptionalNullable<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_candidate_count: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum GitWorkingTreeFingerprintResponse {
    Ready {
        project: String,
        fingerprint_version: u8,
        fingerprint: String,
        changed_path_count: Number,
    },
    NotGitRepository {
        project: String,
        fingerprint_version: u8,
        fingerprint: (),
        message: String,
    },
    Unknown {
        project: String,
        fingerprint_version: u8,
        fingerprint: (),
        message: String,
    },
}

pub type GitWorkingTreeFingerprintOptions = ProjectOptions;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GitQuickSummaryDiffStats {
    pub additions: JsSafeU64,
    pub deletions: JsSafeU64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum GitQuickSummaryResponse {
    Ready {
        project: String,
        branch: String,
        has_changes: bool,
        has_untracked: bool,
        diff_stats: Option<GitQuickSummaryDiffStats>,
    },
    NotGitRepository {
        project: String,
        message: String,
    },
    Unknown {
        project: String,
        message: String,
    },
}

pub type GitQuickSummaryOptions = ProjectOptions;
