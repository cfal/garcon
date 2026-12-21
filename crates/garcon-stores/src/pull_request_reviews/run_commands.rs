use std::time::Duration;

use garcon_contract::{
    gh::PullRequestSummary,
    pull_request_reviews::{
        PullRequestReviewPost, PullRequestReviewPostStatus, PullRequestReviewRepository,
        PullRequestReviewRunState as State, PullRequestReviewTrigger as Trigger,
        is_active_pull_request_review_run,
    },
};
use garcon_js::{Number, clock::to_iso_string};

use super::{
    errors::review_conflict,
    readback::SnapshotRows,
    selection::{AutoReviewDecision, ReviewEligibilityInput, decide_queued_auto_review},
    store::{PullRequestReviewStore, RunPayload, StoredRun},
};
use crate::error::StoreResult;

type Result<T> = StoreResult<T>;
const AUTO_REVIEW_WINDOW: Duration = Duration::from_secs(24 * 60 * 60);

pub struct RunSettlement {
    pub state: State,
    pub message: Option<String>,
    pub reviewed_sha: Option<String>,
    pub review: Option<String>,
}

impl RunSettlement {
    pub fn end(state: State, message: impl Into<String>) -> Self {
        Self {
            state,
            message: Some(message.into()),
            reviewed_sha: None,
            review: None,
        }
    }
}

pub struct ClaimedReview {
    pub run: StoredRun,
    pub repository: PullRequestReviewRepository,
}

pub enum StopDisposition {
    Queued(SnapshotRows),
    Running(String),
}

impl PullRequestReviewStore {
    pub fn queue_review(&self, repository: &str, number: Number, now: i64) -> Result<StoredRun> {
        self.require_repository(repository)?;
        let pull = self.require_pull(repository, number)?;
        self.enqueue_checked(repository, &pull, Trigger::Manual, now)
    }

    pub(super) fn enqueue_checked(
        &self,
        repository: &str,
        pull: &PullRequestSummary,
        trigger: Trigger,
        now: i64,
    ) -> Result<StoredRun> {
        self.assert_legacy_repository_active(repository)?;
        if self.has_active_run(repository, pull.number)? {
            return Err(review_conflict("This pull request is already being reviewed.").into());
        }
        let run = StoredRun {
            id: uuid::Uuid::new_v4().to_string(),
            repository_id: repository.to_owned(),
            number: pull.number,
            head_sha: pull.head_ref_oid.clone(),
            state: State::Queued,
            created_at: to_iso_string(now)?,
            payload: RunPayload {
                title: pull.title.clone(),
                reviewed_sha: None,
                trigger,
                message: None,
                chat_id: None,
                turn_id: None,
                started_at: None,
                finished_at: None,
                post: unposted(),
                chat_archived: false,
            },
        };
        self.insert_run(&run)?;
        Ok(run)
    }

    pub fn claim_review(&self, id: &str, chat: &str, now: i64) -> Result<Option<ClaimedReview>> {
        let Some(queued) = self.run(id)?.filter(|run| run.state == State::Queued) else {
            return Ok(None);
        };
        let Some(repository) = self.get_repository(&queued.repository_id)? else {
            return Ok(None);
        };
        self.assert_legacy_repository_active(&repository.id)?;
        if !self.can_claim_repository(&repository.id)? {
            return Ok(None);
        }
        if queued.payload.trigger == Trigger::Auto
            && !self.should_start_auto(&repository, &queued, now)?
        {
            self.settle_review(
                id,
                RunSettlement::end(
                    State::Interrupted,
                    "The automatic review is no longer eligible to start.",
                ),
                now,
            )?;
            return Ok(None);
        }
        let at = to_iso_string(now)?;
        let claimed = self.update_run(
            id,
            |mut run| {
                if run.state != State::Queued {
                    return None;
                }
                run.state = State::Reviewing;
                run.payload.chat_id = Some(chat.to_owned());
                run.payload.started_at = Some(at);
                Some(run)
            },
            None,
        )?;
        Ok(claimed.map(|run| ClaimedReview { run, repository }))
    }

    fn should_start_auto(
        &self,
        repo: &PullRequestReviewRepository,
        queued: &StoredRun,
        now: i64,
    ) -> Result<bool> {
        if !repo.input.settings.auto_review {
            return Ok(false);
        }
        let Some(pull) = self.pull(&repo.id, queued.number)? else {
            return Ok(false);
        };
        if pull.head_ref_oid != queued.head_sha {
            return Ok(false);
        }
        let mut history = self.selection_history(&repo.id, queued.number, &queued.head_sha)?;
        history.active = false;
        let since = to_iso_string(now.saturating_sub(AUTO_REVIEW_WINDOW.as_millis() as i64))?;
        Ok(decide_queued_auto_review(&ReviewEligibilityInput {
            settings: &repo.input.settings,
            pull: &pull,
            history,
            started_in_last_day: self.automatic_runs_since(&repo.id, &since)?,
        }) == AutoReviewDecision::Review)
    }

    pub fn stop_or_inspect(&self, id: &str, now: i64) -> Result<StopDisposition> {
        let run = self
            .run(id)?
            .filter(|run| is_active_pull_request_review_run(run.state))
            .ok_or_else(|| review_conflict("This review is not running."))?;
        if run.state == State::Queued {
            self.settle_review(
                id,
                RunSettlement::end(State::Stopped, "Stopped before it started."),
                now,
            )?;
            return Ok(StopDisposition::Queued(self.snapshot_rows()?));
        }
        let chat = run
            .payload
            .chat_id
            .filter(|chat| !chat.is_empty())
            .ok_or_else(|| {
                review_conflict("This review is still starting. Try again in a moment.")
            })?;
        Ok(StopDisposition::Running(chat))
    }

    pub fn record_turn_id(&self, id: &str, chat: &str, turn: String) -> Result<()> {
        self.update_run(
            id,
            |mut current| {
                if !is_active_pull_request_review_run(current.state)
                    || current.payload.chat_id.as_deref() != Some(chat)
                {
                    return None;
                }
                current.payload.turn_id = Some(turn);
                Some(current)
            },
            None,
        )?;
        Ok(())
    }

    pub fn settle_review(
        &self,
        id: &str,
        settlement: RunSettlement,
        now: i64,
    ) -> Result<(Option<StoredRun>, bool)> {
        let review = settlement.review.as_deref().map(Some);
        let at = to_iso_string(now)?;
        let settled = self.update_run(
            id,
            |mut current| {
                if !is_active_pull_request_review_run(current.state) {
                    return None;
                }
                current.state = settlement.state;
                current.payload.message = settlement.message;
                current.payload.reviewed_sha = settlement.reviewed_sha;
                if current.payload.finished_at.is_none() {
                    current.payload.finished_at = Some(at);
                }
                Some(current)
            },
            review,
        )?;
        let auto_post =
            if let Some(run) = settled.as_ref().filter(|run| run.state == State::Completed) {
                self.get_repository(&run.repository_id)?
                    .is_some_and(|repo| repo.input.settings.auto_post)
            } else {
                false
            };
        Ok((settled, auto_post))
    }
}

pub(super) fn unposted() -> PullRequestReviewPost {
    PullRequestReviewPost {
        actor: None,
        status: PullRequestReviewPostStatus::None,
        comment_url: None,
        posted_at: None,
        abandoned_at: None,
        message: None,
    }
}

#[cfg(test)]
mod tests;
