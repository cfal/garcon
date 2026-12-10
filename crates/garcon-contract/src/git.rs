//! Git request, response and executor RPC method shapes shared with `contract/git.ts`.

use garcon_js::Number;

use crate::js_safe_u64::JsSafeU64;
use serde::{Deserialize, Serialize};

pub use crate::git_refs::{
    GIT_REF_RESULT_LIMITS, GitRefKind, GitRefOption, GitRefSort, GitRefsResponse,
};

mod comparison;
mod history;
mod operations;
mod review;
mod tree;
mod workbench;

pub use comparison::*;
pub use history::*;
pub use operations::*;
pub use review::*;
pub use tree::*;
pub use workbench::*;

/// The limits of a rendered diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GitDiffLimits {
    pub max_batch_files: usize,
    pub max_context_lines: usize,
    pub max_patch_bytes: usize,
    pub max_rendered_rows: usize,
    pub max_line_bytes: usize,
}

pub const GIT_DIFF_LIMITS: GitDiffLimits = GitDiffLimits {
    max_batch_files: 64,
    max_context_lines: 50,
    max_patch_bytes: 1_000_000,
    max_rendered_rows: 20_000,
    max_line_bytes: 20_000,
};

/// The limits of a review document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitReviewDocumentLimits {
    pub max_summary_files: usize,
    pub max_body_batch_files: usize,
    pub max_loaded_rows: usize,
    pub max_loaded_patch_bytes: usize,
    pub max_file_rows: usize,
    pub max_file_patch_bytes: usize,
    pub max_line_bytes: usize,
    pub max_context_lines: usize,
    pub body_concurrency: usize,
}

pub const GIT_REVIEW_DOCUMENT_LIMITS: GitReviewDocumentLimits = GitReviewDocumentLimits {
    max_summary_files: 10_000,
    max_body_batch_files: 24,
    max_loaded_rows: 100_000,
    max_loaded_patch_bytes: 10_000_000,
    max_file_rows: 50_000,
    max_file_patch_bytes: 5_000_000,
    max_line_bytes: GIT_DIFF_LIMITS.max_line_bytes,
    max_context_lines: GIT_DIFF_LIMITS.max_context_lines,
    body_concurrency: 4,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitCall<Q> {
    pub input: Q,
    pub budget_ms: Number,
}

macro_rules! git_methods {
    ($review:ident, $selection:ident, $hunk:ident; $($variant:ident, $name:literal, $rpc:literal, $input:ty, $output:ty);+ $(;)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum GitMethod {
            $(#[serde(rename = $name)] $variant),+
        }

        pub const GIT_METHODS: &[GitMethod] = &[$(GitMethod::$variant),+];

        impl GitMethod {
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $name),+ }
            }

            pub const fn rpc_method(self) -> &'static str {
                match self { $(Self::$variant => $rpc),+ }
            }
        }

        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(tag = "method", content = "request")]
        pub enum GitRequests<
            $review = GitReviewDocumentFileBodiesOptions,
            $selection = StageSelectionOptions,
            $hunk = StageHunkOptions,
        > {
            $(#[serde(rename = $name)] $variant($input)),+
        }

        impl<$review, $selection, $hunk> GitRequests<$review, $selection, $hunk> {
            pub const fn method(&self) -> GitMethod {
                match self { $(Self::$variant(_) => GitMethod::$variant),+ }
            }
        }

        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(tag = "method", content = "request")]
        pub enum GitCalls<$review, $selection, $hunk> {
            $(#[serde(rename = $rpc)] $variant(GitCall<$input>)),+
        }

        impl<$review, $selection, $hunk> GitCalls<$review, $selection, $hunk> {
            pub const fn method(&self) -> GitMethod {
                match self { $(Self::$variant(_) => GitMethod::$variant),+ }
            }
        }

        #[derive(Debug, Clone, PartialEq, Serialize)]
        #[serde(untagged)]
        pub enum GitResults {
            $($variant($output)),+
        }
    };
}

git_methods! {
    ReviewBodies, Selection, Hunk;
    GetStatus, "getStatus", "git.getStatus", ProjectOptions, GitStatus;
    InitialCommit, "initialCommit", "git.initialCommit", ProjectOptions, GitMutationResult;
    Commit, "commit", "git.commit", CommitOptions, GitCommitResult;
    GetBranches, "getBranches", "git.getBranches", ProjectOptions, GitBranchesResult;
    GetRefs, "getRefs", "git.getRefs", GitRefsOptions, GitRefsResponse;
    Checkout, "checkout", "git.checkout", CheckoutOptions, GitMutationResult;
    CreateBranch, "createBranch", "git.createBranch", BranchOptions, GitMutationResult;
    GetRemoteStatus, "getRemoteStatus", "git.getRemoteStatus", ProjectOptions, GitRemoteStatus;
    GetRemotes, "getRemotes", "git.getRemotes", ProjectOptions, GitRemotesResult;
    Fetch, "fetch", "git.fetch", ProjectOptions, GitMutationResult;
    Pull, "pull", "git.pull", ProjectOptions, GitMutationResult;
    Push, "push", "git.push", PushOptions, GitMutationResult;
    Discard, "discard", "git.discard", FileOptions, GitMutationResult;
    DeleteUntracked, "deleteUntracked", "git.deleteUntracked", FileOptions, GitMutationResult;
    GetWorkbenchSnapshot, "getWorkbenchSnapshot", "git.getWorkbenchSnapshot", GitWorkbenchSnapshotOptions, GitWorkbenchSnapshotResponse;
    GetWorkingTreeFingerprint, "getWorkingTreeFingerprint", "git.getWorkingTreeFingerprint", GitWorkingTreeFingerprintOptions, GitWorkingTreeFingerprintResponse;
    GetQuickSummary, "getQuickSummary", "git.getQuickSummary", GitQuickSummaryOptions, GitQuickSummaryResponse;
    GetReviewDocumentFileBodies, "getReviewDocumentFileBodies", "git.getReviewDocumentFileBodies", ReviewBodies, GitReviewDocumentFileBodiesResponse;
    GetHistoryCommits, "getHistoryCommits", "git.getHistoryCommits", GitHistoryCommitListOptions, GitHistoryCommitListResponse;
    GetCommitSnapshot, "getCommitSnapshot", "git.getCommitSnapshot", GitCommitSnapshotOptions, GitCommitSnapshotResponse;
    GetComparisonSnapshot, "getComparisonSnapshot", "git.getComparisonSnapshot", GitComparisonSnapshotOptions, GitComparisonSnapshotResponse;
    GetComparisonFreshness, "getComparisonFreshness", "git.getComparisonFreshness", GitComparisonFreshnessOptions, GitComparisonFreshnessResponse;
    StageSelection, "stageSelection", "git.stageSelection", Selection, GitMutationResult;
    StageHunk, "stageHunk", "git.stageHunk", Hunk, GitMutationResult;
    GetConflicts, "getConflicts", "git.getConflicts", ProjectOptions, GitConflictsResult;
    GetConflictDetails, "getConflictDetails", "git.getConflictDetails", ConflictDetailsOptions, GitConflictDetails;
    AcceptConflictSide, "acceptConflictSide", "git.acceptConflictSide", ConflictAcceptOptions, GitMutationResult;
    MarkConflictResolved, "markConflictResolved", "git.markConflictResolved", FileOptions, GitMutationResult;
    GetStashes, "getStashes", "git.getStashes", ProjectOptions, GitStashesResult;
    CreateStash, "createStash", "git.createStash", StashCreateOptions, GitMutationResult;
    ApplyStash, "applyStash", "git.applyStash", StashRefOptions, GitMutationResult;
    PopStash, "popStash", "git.popStash", StashRefOptions, GitMutationResult;
    DropStash, "dropStash", "git.dropStash", StashRefOptions, GitMutationResult;
    GetFileHistory, "getFileHistory", "git.getFileHistory", FileHistoryOptions, GitFileHistoryResult;
    GetBlame, "getBlame", "git.getBlame", BlameOptions, GitBlameResult;
    GetGraph, "getGraph", "git.getGraph", GraphOptions, GitGraphResult;
    GetRepoInfo, "getRepoInfo", "git.getRepoInfo", ProjectOptions, RepoInfo;
    GetWorktrees, "getWorktrees", "git.getWorktrees", ProjectOptions, GitWorktreesResult;
    GetTargetCandidates, "getTargetCandidates", "git.getTargetCandidates", ProjectOptions, GitTargetCandidatesResult;
    CreateWorktree, "createWorktree", "git.createWorktree", CreateWorktreeOptions, GitMutationResult;
    RemoveWorktree, "removeWorktree", "git.removeWorktree", RemoveWorktreeOptions, GitMutationResult;
    CommitIndex, "commitIndex", "git.commitIndex", CommitIndexOptions, GitMutationResult;
    StagePaths, "stagePaths", "git.stagePaths", StagePathsOptions, GitMutationResult;
    RevertCommit, "revertCommit", "git.revertCommit", RevertCommitOptions, GitMutationResult;
    CollectCommitMessageContext, "collectCommitMessageContext", "git.collectCommitMessageContext", CommitMessageContextOptions, GitCommitMessageContextResult;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_call_keeps_its_name_on_the_wire() {
        assert_eq!(GIT_METHODS.len(), 45);
        for method in GIT_METHODS {
            assert_eq!(json!(method), json!(method.as_str()), "{method:?}");
            assert_eq!(
                serde_json::from_value::<GitMethod>(json!(method.as_str())).unwrap(),
                *method
            );
        }
        assert_eq!(
            GitMethod::GetComparisonFreshness.as_str(),
            "getComparisonFreshness"
        );
        assert!(serde_json::from_value::<GitMethod>(json!("getStatus ")).is_err());
    }

    #[test]
    fn executor_git_operations_expose_neither_http_formatting_nor_model_generation() {
        assert_eq!(GIT_METHODS.len(), 45);
        assert!(GIT_METHODS.iter().all(|method| {
            !matches!(
                method.as_str(),
                "toHttpError" | "generateCommitMessageForFiles"
            )
        }));
    }

    #[test]
    fn review_limits_share_the_diff_limits() {
        assert_eq!(
            GIT_REVIEW_DOCUMENT_LIMITS.max_line_bytes,
            GIT_DIFF_LIMITS.max_line_bytes
        );
        assert_eq!(
            GIT_REVIEW_DOCUMENT_LIMITS.max_context_lines,
            GIT_DIFF_LIMITS.max_context_lines
        );
        assert_eq!(GIT_DIFF_LIMITS.max_batch_files, 64);
        assert_eq!(GIT_REVIEW_DOCUMENT_LIMITS.body_concurrency, 4);
        assert_eq!(GIT_WORKING_TREE_FINGERPRINT_VERSION, 1);
    }
}
