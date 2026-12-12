use garcon_contract::pull_request_reviews::{PullRequestReviewPost, PullRequestReviewPostStatus};
use garcon_js::clock::to_iso_string;
use rusqlite::{OptionalExtension, params};

use crate::error::StoreResult;

use super::{
    errors::review_conflict,
    store::{PullRequestReviewStore, json_column},
    trigger_policy::EligiblePull,
    triggers::PullRequestTriggerClaim,
};

pub struct PullRequestWorkflowPostWork {
    pub claim: PullRequestTriggerClaim,
    pub run_id: String,
    pub post: Option<PullRequestReviewPost>,
}

impl PullRequestReviewStore {
    pub fn workflow_post_for_run(
        &self,
        run_id: &str,
    ) -> StoreResult<Option<PullRequestReviewPost>> {
        self.read(|db| {
            Ok(db.query_row(
                "SELECT payload_json FROM pr_workflow_posts AS post JOIN pr_workflow_claims AS claim
                 ON claim.id = post.claim_id WHERE claim.run_id = ?",
                [run_id], |row| json_column(row, 0),
            ).optional()?)
        })
    }

    pub fn pull_request_workflow_post_work(
        &self,
        trigger_id: &str,
        generation: u32,
    ) -> StoreResult<Option<PullRequestWorkflowPostWork>> {
        self.read(|db| {
            Ok(db.query_row(
                "SELECT claim.id, claim.number, claim.head_sha, claim.run_id, post.claim_id IS NOT NULL, post.payload_json
                 FROM pr_workflow_claims AS claim LEFT JOIN pr_workflow_posts AS post ON post.claim_id = claim.id
                 WHERE trigger_id = ? AND generation = ? AND state = 'started'
                 ORDER BY claim.rowid DESC LIMIT 1",
                params![trigger_id, generation], |row| Ok(PullRequestWorkflowPostWork {
                    claim: PullRequestTriggerClaim {
                        id: row.get(0)?,
                        trigger_id: trigger_id.to_owned(),
                        generation,
                        event: EligiblePull { number: row.get(1)?, head: row.get(2)? },
                    },
                    run_id: row.get(3)?,
                    post: if row.get::<_, bool>(4)? { Some(json_column(row, 5)?) } else { None },
                }),
            ).optional()?)
        })
    }

    pub fn begin_pull_request_workflow_post(
        &self,
        claim: &PullRequestTriggerClaim,
        run_id: &str,
        post: &PullRequestReviewPost,
    ) -> StoreResult<bool> {
        self.write(|db| {
            Ok(db.execute(
                "INSERT INTO pr_workflow_posts (claim_id, payload_json)
                 SELECT claim.id, ?3 FROM pr_workflow_claims AS claim
                 JOIN pr_workflow_triggers AS trigger ON trigger.id = claim.trigger_id
                 WHERE claim.id = ?1 AND claim.run_id = ?2 AND claim.state = 'started'
                 AND claim.generation = trigger.generation AND trigger.enabled = 1
                 ON CONFLICT(claim_id) DO NOTHING",
                params![claim.id, run_id, serde_json::to_string(post)?],
            )? == 1)
        })
    }

    pub fn finish_pull_request_workflow_post(
        &self,
        claim_id: &str,
        post: &PullRequestReviewPost,
    ) -> StoreResult<()> {
        if post.status == PullRequestReviewPostStatus::Unknown {
            return Err(review_conflict("An uncertain comment cannot be reset or retried.").into());
        }
        self.write(|db| {
            db.execute(
                "UPDATE pr_workflow_posts SET payload_json = ?2 WHERE claim_id = ?1
                 AND json_extract(payload_json, '$.status') = 'unknown'",
                params![claim_id, serde_json::to_string(post)?],
            )?;
            Ok(())
        })
    }

    pub fn abandon_pull_request_workflow_post(
        &self,
        run_id: &str,
        now: i64,
    ) -> StoreResult<PullRequestReviewPost> {
        self.write(|db| {
            let existing: Option<(String, PullRequestReviewPost)> = db.query_row(
                "SELECT post.claim_id, post.payload_json FROM pr_workflow_posts AS post
                 JOIN pr_workflow_claims AS claim ON claim.id = post.claim_id
                 WHERE claim.run_id = ? AND claim.state = 'started'",
                [run_id],
                |row| Ok((row.get(0)?, json_column(row, 1)?)),
            ).optional()?;
            let Some((claim_id, mut post)) =
                existing.filter(|(_, post)| post.status == PullRequestReviewPostStatus::Unknown)
            else {
                return Err(review_conflict("Only an unresolved workflow post can be abandoned.").into());
            };
            post.status = PullRequestReviewPostStatus::Abandoned;
            post.abandoned_at = Some(to_iso_string(now)?);
            post.message = Some("Post recovery was abandoned. The comment may already exist on GitHub. This run will not post it again.".to_owned());
            db.execute(
                "UPDATE pr_workflow_posts SET payload_json = ? WHERE claim_id = ?",
                params![serde_json::to_string(&post)?, claim_id],
            )?;
            Ok(post)
        })
    }
}
