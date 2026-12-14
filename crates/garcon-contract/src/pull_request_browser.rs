use serde::{Deserialize, Serialize};

use crate::{
    executor_path::ExecutorPath,
    gh::{GhRepositoryIdentity, PullRequestSummary},
    pull_request_reviews::PullRequestReviewScan,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectPullRequestRepository {
    pub executor_id: String,
    pub project_path: ExecutorPath,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScanPullRequestRepository {
    pub connection_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HandoverPullRequestRepository {
    pub connection_id: String,
    pub expected_updated_at: String,
    pub expected_viewer_login: String,
    pub confirm: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestConnection {
    pub id: String,
    pub executor_id: String,
    pub project_path: ExecutorPath,
    pub repository: GhRepositoryIdentity,
    pub url: String,
    pub viewer_login: Option<String>,
    pub updated_at: String,
    pub scan: PullRequestReviewScan,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_review: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestConnectionsResponse {
    pub connections: Vec<PullRequestConnection>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestConnectionResponse {
    pub connection: PullRequestConnection,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestBrowserList {
    pub connection: PullRequestConnection,
    pub pulls: Vec<PullRequestSummary>,
}
