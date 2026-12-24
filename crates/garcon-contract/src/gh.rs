use garcon_js::Number;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::git::{GitCall, GitReviewFilePatchBody, GitReviewFileSummary};
use crate::js_safe_u64::JsSafeU64;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GhRepositoryIdentity {
    pub host: String,
    pub name_with_owner: String,
}

macro_rules! gh_methods {
    ($($variant:ident, $name:literal, $rpc:literal, $input:ty, $output:ty);+ $(;)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum GhMethod {
            $(#[serde(rename = $name)] $variant),+
        }

        pub const GH_METHODS: &[GhMethod] = &[$(GhMethod::$variant),+];

        impl GhMethod {
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $name),+ }
            }

            pub const fn rpc_method(self) -> &'static str {
                match self { $(Self::$variant => $rpc),+ }
            }
        }

        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(tag = "method", content = "request")]
        pub enum GhRequests {
            $(#[serde(rename = $name)] $variant($input)),+
        }

        impl GhRequests {
            pub const fn method(&self) -> GhMethod {
                match self { $(Self::$variant(_) => GhMethod::$variant),+ }
            }
        }

        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(tag = "method", content = "request")]
        pub enum GhCalls {
            $(#[serde(rename = $rpc)] $variant(GitCall<$input>)),+
        }

        impl GhCalls {
            pub const fn method(&self) -> GhMethod {
                match self { $(Self::$variant(_) => GhMethod::$variant),+ }
            }
        }

        #[derive(Debug, Clone, PartialEq, Serialize)]
        #[serde(untagged)]
        pub enum GhResults {
            $($variant($output)),+
        }
    };
}

gh_methods! {
    GetStatus, "getStatus", "gh.getStatus", GhStatusRequest, GhStatusResponse;
    ListPullRequests, "listPullRequests", "gh.listPullRequests", ListPullRequestsRequest, PullRequestListResult;
    GetPullRequest, "getPullRequest", "gh.getPullRequest", GetPullRequestRequest, Box<PullRequestDetail>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GhAvailabilityReason {
    Authenticated,
    Unauthenticated,
    GhMissing,
    AuthError,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GhStatusResponse {
    pub available: bool,
    pub authenticated: bool,
    pub reason: GhAvailabilityReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GhStatusRequest {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListPullRequestsRequest {
    pub project_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetPullRequestRequest {
    pub project_path: String,
    pub repository: GhRepositoryIdentity,
    pub number: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PullRequestState {
    Open,
    Closed,
    Merged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PullRequestChecksState {
    Passing,
    Failing,
    Pending,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestAuthorAssociation {
    Owner,
    Member,
    Collaborator,
    Contributor,
    FirstTimeContributor,
    FirstTimer,
    Mannequin,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PullRequestReviewRequest {
    Me,
    Team,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PullRequestMergeable {
    Mergeable,
    Conflicting,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PullRequestThreadSide {
    Before,
    After,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PullRequestCheckState {
    Success,
    Failure,
    Pending,
    Neutral,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestSummary {
    pub number: Number,
    pub title: String,
    pub state: PullRequestState,
    pub is_draft: bool,
    pub author: String,
    pub head_ref_name: String,
    pub base_ref_name: String,
    pub additions: JsSafeU64,
    pub deletions: JsSafeU64,
    pub changed_files: JsSafeU64,
    pub created_at: String,
    pub updated_at: String,
    pub url: String,
    pub review_decision: Option<PullRequestReviewDecision>,
    pub checks_state: PullRequestChecksState,
    pub head_ref_oid: String,
    pub is_cross_repository: bool,
    pub author_association: PullRequestAuthorAssociation,
    pub author_is_bot: bool,
    pub authored_by_viewer: bool,
    pub labels: Vec<String>,
    pub review_request: Option<PullRequestReviewRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestRepository {
    pub name_with_owner: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestListResult {
    pub pulls: Vec<PullRequestSummary>,
    pub repo: Option<PullRequestRepository>,
    pub viewer_login: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestReviewCommentItem {
    pub id: Number,
    pub author: String,
    pub body: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestThread {
    pub id: String,
    pub path: String,
    pub side: PullRequestThreadSide,
    pub line: Number,
    pub diff_hunk: String,
    pub is_outdated: bool,
    pub comments: Vec<PullRequestReviewCommentItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestCheck {
    pub name: String,
    pub state: PullRequestCheckState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestDetail {
    pub number: Number,
    pub title: String,
    pub body: String,
    pub state: PullRequestState,
    pub is_draft: bool,
    pub author: String,
    pub head_ref_name: String,
    pub base_ref_name: String,
    pub additions: JsSafeU64,
    pub deletions: JsSafeU64,
    pub changed_files: JsSafeU64,
    pub created_at: String,
    pub updated_at: String,
    pub url: String,
    pub head_ref_oid: String,
    pub mergeable: PullRequestMergeable,
    pub review_decision: Option<PullRequestReviewDecision>,
    pub checks: Vec<PullRequestCheck>,
    pub files: Vec<GitReviewFileSummary>,
    pub file_bodies: IndexMap<String, GitReviewFilePatchBody>,
    pub threads: Vec<PullRequestThread>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_call_keeps_its_name_on_the_wire() {
        assert_eq!(GH_METHODS.len(), 3);
        for method in GH_METHODS {
            assert_eq!(json!(method), json!(method.as_str()), "{method:?}");
            assert_eq!(
                serde_json::from_value::<GhMethod>(json!(method.as_str())).unwrap(),
                *method
            );
        }
    }
}
