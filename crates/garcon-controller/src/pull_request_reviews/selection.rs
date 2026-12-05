pub use garcon_stores::pull_request_reviews::selection::{
    AutoReviewDecision, AutoReviewInput, ReviewEligibilityInput, decide_auto_review,
    decide_queued_auto_review,
};

#[cfg(test)]
mod tests {
    use garcon_cases::{CaseError, replay, unknown};
    use garcon_contract::{
        gh::PullRequestSummary, pull_request_reviews::PullRequestReviewSettings,
    };
    use garcon_stores::pull_request_reviews::store::ReviewSelectionHistory;
    use serde::Deserialize;
    use serde_json::{Value, json};

    use super::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Case {
        settings: PullRequestReviewSettings,
        pull: PullRequestSummary,
        history: ReviewSelectionHistory,
        started_in_last_day: u64,
        head_observed_at: Option<i64>,
        now: Option<i64>,
    }

    #[test]
    fn original_selection_cases_match() {
        replay(
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/review-selection"),
            |function, args| {
                let mut input = unknown(function, args.first())?.into_owned();
                // Typed integer fields have no distinct negative zero.
                for path in [
                    "/settings/debounceMinutes",
                    "/settings/maxAttemptsPerCommit",
                    "/settings/dailyReviewLimit",
                    "/settings/filters/maxChangedLines",
                    "/history/attempts",
                    "/startedInLastDay",
                    "/headObservedAt",
                    "/now",
                ] {
                    if let Some(value) = input.pointer_mut(path)
                        && value
                            .as_f64()
                            .is_some_and(|number| number == 0.0 && number.is_sign_negative())
                    {
                        *value = Value::from(0);
                    }
                }
                let case: Case = serde_json::from_value(input).unwrap();
                let eligibility = ReviewEligibilityInput {
                    settings: &case.settings,
                    pull: &case.pull,
                    history: case.history,
                    started_in_last_day: case.started_in_last_day,
                };
                Ok(json!(match function {
                    "decideAutoReview" => decide_auto_review(&AutoReviewInput {
                        eligibility,
                        head_observed_at: case.head_observed_at.unwrap(),
                        now: case.now.unwrap(),
                    }),
                    "decideQueuedAutoReview" => decide_queued_auto_review(&eligibility),
                    _ => return Err(CaseError::unhandled(function)),
                }))
            },
        );
    }
}
