//! Ports `legacy/server/controller/pull-request-reviews/selection.ts`.

use super::store::ReviewSelectionHistory;
use garcon_contract::{
    gh::{PullRequestAuthorAssociation, PullRequestSummary},
    pull_request_reviews::{PullRequestReviewSettings, PullRequestReviewSkipReason},
};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum AutoReviewDecision {
    Review,
    Wait,
    Settled,
    Skip { reason: PullRequestReviewSkipReason },
}

pub struct ReviewEligibilityInput<'a> {
    pub settings: &'a PullRequestReviewSettings,
    pub pull: &'a PullRequestSummary,
    pub history: ReviewSelectionHistory,
    pub started_in_last_day: u64,
}

pub struct AutoReviewInput<'a> {
    pub eligibility: ReviewEligibilityInput<'a>,
    pub head_observed_at: i64,
    pub now: i64,
}

fn filter_reason(
    settings: &PullRequestReviewSettings,
    pull: &PullRequestSummary,
) -> Option<PullRequestReviewSkipReason> {
    use PullRequestReviewSkipReason::*;

    let filters = &settings.filters;
    if filters.skip_drafts && pull.is_draft {
        return Some(Draft);
    }
    if filters.trusted_authors_only
        && !pull.authored_by_viewer
        && !matches!(
            pull.author_association,
            PullRequestAuthorAssociation::Owner
                | PullRequestAuthorAssociation::Member
                | PullRequestAuthorAssociation::Collaborator
        )
    {
        return Some(UntrustedAuthor);
    }
    if pull.is_cross_repository {
        return Some(Fork);
    }
    if !filters.base_branches.is_empty() && !filters.base_branches.contains(&pull.base_ref_name) {
        return Some(BaseBranch);
    }
    if pull
        .labels
        .iter()
        .any(|label| filters.exclude_labels.contains(label))
    {
        return Some(Label);
    }
    if !filters.include_labels.is_empty()
        && !pull
            .labels
            .iter()
            .any(|label| filters.include_labels.contains(label))
    {
        return Some(Label);
    }
    if filters
        .max_changed_lines
        .is_some_and(|max| pull.additions.0 + pull.deletions.0 > max as f64)
    {
        return Some(TooLarge);
    }
    if settings.only_when_review_requested && pull.review_request.is_none() {
        return Some(ReviewNotRequested);
    }
    None
}

fn eligibility_decision(input: &ReviewEligibilityInput<'_>) -> AutoReviewDecision {
    let history = input.history;
    if history.active || history.completed {
        return AutoReviewDecision::Settled;
    }
    if let Some(reason) = filter_reason(input.settings, input.pull) {
        return AutoReviewDecision::Skip { reason };
    }
    if history.stopped {
        return AutoReviewDecision::Skip {
            reason: PullRequestReviewSkipReason::Stopped,
        };
    }
    if history.attempts >= input.settings.max_attempts_per_commit {
        return AutoReviewDecision::Skip {
            reason: PullRequestReviewSkipReason::AttemptsExhausted,
        };
    }
    AutoReviewDecision::Review
}

pub fn decide_queued_auto_review(input: &ReviewEligibilityInput<'_>) -> AutoReviewDecision {
    let eligible = eligibility_decision(input);
    if eligible != AutoReviewDecision::Review {
        return eligible;
    }
    daily_limit_decision(input)
}

fn daily_limit_decision(input: &ReviewEligibilityInput<'_>) -> AutoReviewDecision {
    if input.started_in_last_day >= input.settings.daily_review_limit {
        AutoReviewDecision::Skip {
            reason: PullRequestReviewSkipReason::DailyLimit,
        }
    } else {
        AutoReviewDecision::Review
    }
}

pub fn decide_auto_review(input: &AutoReviewInput<'_>) -> AutoReviewDecision {
    let eligible = eligibility_decision(&input.eligibility);
    if eligible != AutoReviewDecision::Review {
        return eligible;
    }
    if (i128::from(input.now) - i128::from(input.head_observed_at))
        < i128::from(input.eligibility.settings.debounce_minutes) * 60_000
    {
        return AutoReviewDecision::Wait;
    }
    daily_limit_decision(&input.eligibility)
}
