use std::error::Error;

use garcon_contract::{
    gh::{GhRepositoryIdentity, PullRequestListResult, PullRequestSummary},
    gh_identity::{gh_repository_identity, same_gh_repository},
    pull_request_reviews::{
        PullRequestAutoReviewStatus, PullRequestReviewRepository, PullRequestReviewScan,
        PullRequestReviewScanStatus, PullRequestReviewSettings, PullRequestReviewTrigger,
    },
};
use garcon_js::clock::to_iso_string;

use super::{
    selection::{AutoReviewDecision, AutoReviewInput, ReviewEligibilityInput, decide_auto_review},
    store::{PullRequestReviewStore, REVIEW_HISTORY_BATCH_SIZE, StoredRepository},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Clone)]
pub struct ScanCheckpoint {
    pub repository: String,
    pub updated_at: String,
    pub runs_revision: u64,
}

pub enum ScanOutcome {
    Stale,
    Repeat,
    RecordedFailure,
    Applied {
        repository: Box<PullRequestReviewRepository>,
        pulls: Vec<PullRequestSummary>,
        checkpoint: ScanCheckpoint,
    },
}

pub enum PullEvaluation {
    Stale,
    More(u64),
    Ready {
        status: PullRequestAutoReviewStatus,
        revision: u64,
        queued: bool,
    },
}

pub struct EvaluatePull {
    pub pull: PullRequestSummary,
    pub settings: PullRequestReviewSettings,
    pub now: i64,
    pub head_observed_at: i64,
    pub started_in_last_day: u64,
}

impl PullRequestReviewStore {
    pub fn prepare_scan(
        &self,
        id: &str,
        expected_updated_at: String,
    ) -> Result<Option<ScanCheckpoint>> {
        if self.repository_updated_at(id)?.as_deref() != Some(expected_updated_at.as_str()) {
            return Ok(None);
        }
        Ok(Some(ScanCheckpoint {
            repository: id.to_owned(),
            updated_at: expected_updated_at,
            runs_revision: self.runs_revision(id),
        }))
    }

    pub fn apply_scan(
        &self,
        checkpoint: ScanCheckpoint,
        identity: GhRepositoryIdentity,
        list: PullRequestListResult,
        now: i64,
    ) -> Result<ScanOutcome> {
        let id = &checkpoint.repository;
        let Some(current) = self
            .get_repository(id)?
            .filter(|repo| repo.updated_at == checkpoint.updated_at)
        else {
            return Ok(ScanOutcome::Stale);
        };
        if self.runs_revision(id) != checkpoint.runs_revision {
            return Ok(ScanOutcome::Repeat);
        }
        let Some(found) = list.repo.filter(|repo| {
            gh_repository_identity(&repo.name_with_owner, &repo.url)
                .is_some_and(|actual| same_gh_repository(&actual, &identity))
        }) else {
            self.record_scan(
                id,
                &PullRequestReviewScan {
                    status: PullRequestReviewScanStatus::Failed,
                    scanned_at: current.scan.scanned_at,
                    message: Some(format!(
                        "The folder is no longer a checkout of {}.",
                        current.name_with_owner
                    )),
                },
                None,
            )?;
            return Ok(ScanOutcome::RecordedFailure);
        };
        if found.name_with_owner != current.name_with_owner
            || found.url != current.url
            || list.viewer_login != current.viewer_login
        {
            self.update_repository(&StoredRepository {
                name_with_owner: found.name_with_owner,
                url: found.url,
                viewer_login: list.viewer_login,
                ..StoredRepository::from_repository(current)
            })?;
        }
        self.record_scan(
            id,
            &PullRequestReviewScan {
                status: PullRequestReviewScanStatus::Ok,
                scanned_at: Some(to_iso_string(now)?),
                message: None,
            },
            Some(&list.pulls),
        )?;
        Ok(ScanOutcome::Applied {
            repository: Box::new(self.require_repository(id)?),
            pulls: list.pulls,
            checkpoint,
        })
    }

    pub fn record_scan_failure(
        &self,
        id: &str,
        expected_updated_at: &str,
        status: PullRequestReviewScanStatus,
        message: String,
    ) -> Result<bool> {
        let Some(latest) = self
            .get_repository(id)?
            .filter(|repo| repo.updated_at == expected_updated_at)
        else {
            return Ok(false);
        };
        self.record_scan(
            id,
            &PullRequestReviewScan {
                status,
                scanned_at: latest.scan.scanned_at,
                message: Some(message),
            },
            None,
        )
    }

    pub fn scan_is_current(&self, expected: &ScanCheckpoint) -> Result<bool> {
        Ok(self.repository_updated_at(&expected.repository)?.as_deref()
            == Some(expected.updated_at.as_str())
            && self.runs_revision(&expected.repository) == expected.runs_revision)
    }

    pub fn evaluate_pull(
        &self,
        checkpoint: &ScanCheckpoint,
        input: EvaluatePull,
    ) -> Result<PullEvaluation> {
        if !self.scan_is_current(checkpoint)? {
            return Ok(PullEvaluation::Stale);
        }
        let id = &checkpoint.repository;
        let pull = input.pull;
        if self.mark_outdated(id, pull.number, &pull.head_ref_oid)? == REVIEW_HISTORY_BATCH_SIZE {
            return Ok(PullEvaluation::More(self.runs_revision(id)));
        }
        if !input.settings.auto_review {
            return Ok(PullEvaluation::Ready {
                status: PullRequestAutoReviewStatus::Off,
                revision: self.runs_revision(id),
                queued: false,
            });
        }
        let decision = decide_auto_review(&AutoReviewInput {
            eligibility: ReviewEligibilityInput {
                settings: &input.settings,
                pull: &pull,
                history: self.selection_history(id, pull.number, &pull.head_ref_oid)?,
                started_in_last_day: input.started_in_last_day,
            },
            head_observed_at: input.head_observed_at,
            now: input.now,
        });
        let status = match decision {
            AutoReviewDecision::Skip { reason } => PullRequestAutoReviewStatus::Skipped { reason },
            _ => PullRequestAutoReviewStatus::Eligible,
        };
        let queued = decision == AutoReviewDecision::Review;
        if queued {
            self.enqueue_checked(id, &pull, PullRequestReviewTrigger::Auto, input.now)?;
        }
        Ok(PullEvaluation::Ready {
            status,
            revision: self.runs_revision(id),
            queued,
        })
    }
}

#[cfg(test)]
mod tests;
