use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    gh::GhActorIdentity,
    pull_request_reviews::PullRequestReviewPost,
    workflows::{WorkflowBudget, WorkflowData, WorkflowPreviewResponse, WorkflowTarget},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestEventField {
    Repository,
    Number,
    ObservedHead,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PullRequestTriggerConfig {
    pub connection_id: String,
    pub definition_id: String,
    pub revision: u32,
    pub target: WorkflowTarget,
    pub budget: WorkflowBudget,
    #[serde(deserialize_with = "crate::workflows::read_data")]
    pub fixed_inputs: WorkflowData,
    pub event_inputs: BTreeMap<String, PullRequestEventField>,
    pub filters: PullRequestTriggerFilters,
    pub debounce_minutes: u32,
    pub daily_limit: u32,
    pub max_firings: u32,
    #[serde(default)]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub post_to_github: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PullRequestTriggerFilters {
    pub skip_drafts: bool,
    pub trusted_authors_only: bool,
    pub only_when_review_requested: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestTriggerExclusion {
    Draft,
    Fork,
    UntrustedAuthor,
    ReviewNotRequested,
    InvalidEvent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestTriggerMatch {
    pub number: u32,
    pub observed_head: String,
    pub exclusion: Option<PullRequestTriggerExclusion>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestTriggerPreviewResponse {
    pub config_digest: String,
    pub preview: WorkflowPreviewResponse,
    pub pulls: Vec<PullRequestTriggerMatch>,
    pub posting_actor: Option<GhActorIdentity>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EnablePullRequestTriggerRequest {
    pub config: PullRequestTriggerConfig,
    pub config_digest: String,
    pub expected_generation: Option<u32>,
    #[serde(default)]
    pub confirm_github_posting: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PausePullRequestTriggerRequest {
    pub trigger_id: String,
    pub expected_generation: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestTriggerView {
    pub id: String,
    pub config: PullRequestTriggerConfig,
    pub generation: u32,
    pub enabled: bool,
    pub baseline_established: bool,
    pub pending_claim: bool,
    pub remaining_firings: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestTriggerResponse {
    pub trigger: Option<PullRequestTriggerView>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestWorkflowPostResponse {
    pub post: Option<PullRequestReviewPost>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AbandonPullRequestWorkflowPostRequest {
    pub run_id: String,
    pub confirm: bool,
}
