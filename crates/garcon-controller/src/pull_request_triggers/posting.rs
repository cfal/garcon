use garcon_base::panic_containment::defer;
use garcon_contract::{
    gh::{GH_COMMENT_BODY_MAX_LENGTH, GhActorIdentity, PullRequestMarkedComment, PullRequestState},
    git_error::{GitServiceError, GitServiceErrorCode},
    pull_request_reviews::{
        PullRequestReviewPost, PullRequestReviewPostStatus as Status, parse_reviewed_commit,
        pull_request_review_comment_body, pull_request_review_marker_prefix,
    },
    workflows::WorkflowRunOrigin,
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::{clock::to_iso_string, utf16};
use garcon_stores::{
    pull_request_reviews::{
        database::NormalPayload,
        trigger_policy::approved_pull_request_trigger_digest,
        triggers::{PullRequestTrigger, PullRequestTriggerGeneration},
        workflow_posts::PullRequestWorkflowPostWork,
    },
    workflows::records::{RunStatus, RunTerminal},
};
use tokio_util::sync::CancellationToken;

use super::PullRequestTriggers;

fn post(status: Status, actor: &GhActorIdentity, message: Option<&str>) -> PullRequestReviewPost {
    PullRequestReviewPost {
        actor: Some(actor.clone()),
        status,
        comment_url: None,
        posted_at: None,
        abandoned_at: None,
        message: message.map(str::to_owned),
    }
}

fn marked_comment_url(
    comments: &[PullRequestMarkedComment],
    marker: &str,
    actor: &GhActorIdentity,
) -> Option<String> {
    comments
        .iter()
        .find(|entry| {
            entry.marker.eq_ignore_ascii_case(marker)
                && entry
                    .author
                    .as_ref()
                    .is_some_and(|author| author.id == actor.id)
        })
        .map(|entry| entry.comment.url.clone())
}

impl PullRequestTriggers {
    pub(super) async fn waiting_for_post(
        &self,
        trigger: &PullRequestTrigger,
        connection_id: &str,
        scanned_at: &str,
        stop: &CancellationToken,
    ) -> ExecutorResult<bool> {
        let Some(actor) = trigger.grant.posting_actor.as_ref() else {
            return Ok(false);
        };
        let (connection, pending) = self
            .read(stop, NormalPayload::Small, {
                let id = trigger.id.clone();
                let generation = trigger.generation;
                let connection_id = connection_id.to_owned();
                move |store| {
                    Ok((
                        store.require_pull_request_connection(&connection_id)?,
                        store.pull_request_workflow_post_work(&id, generation)?,
                    ))
                }
            })
            .await?;
        let Some(work) = pending else {
            return Ok(false);
        };
        let reviews = self.reviews()?;
        let number = work.claim.event.number;
        let head = &work.claim.event.head;
        let prefix = pull_request_review_marker_prefix(
            &connection.repository.name_with_owner,
            f64::from(number),
        );
        let marker = format!("<!-- {prefix}{head} -->");
        if let Some(previous) = &work.post {
            if previous.status != Status::Unknown {
                return Ok(false);
            }
            let target = reviews
                .workflow_review_target(&connection, number, stop)
                .await?;
            if let Some(url) = marked_comment_url(&target.marked_comments, &marker, actor) {
                self.record_posted(&work, actor, url).await?;
                return Ok(false);
            }
            return Ok(true);
        }
        if !trigger.enabled
            || connection.scan.scanned_at.as_deref() != Some(scanned_at)
            || approved_pull_request_trigger_digest(
                &connection,
                &trigger.grant.config,
                &trigger.grant.plan_digest,
                &trigger.grant.actor,
                trigger.grant.credential_revision,
                Some(actor),
            ) != trigger.grant.consent_digest
        {
            return Ok(false);
        }
        if !self.grant_actor_current(&trigger.grant) {
            self.revoke_drifted_grant(&trigger.into()).await?;
            return Ok(true);
        }
        let generation = self.generation_signal(&PullRequestTriggerGeneration::from(trigger));
        if generation.is_cancelled() || stop.is_cancelled() {
            return Ok(true);
        }
        let Some(run) = self.workflows()?.journal.run(work.run_id.clone()).await? else {
            return Ok(true);
        };
        if run.summary.status == RunStatus::Active {
            return Ok(true);
        }
        if self
            .workflows()?
            .journal
            .has_outstanding_pr_turn(work.run_id.clone())
            .await?
        {
            return Ok(true);
        }
        let origin = WorkflowRunOrigin::PullRequest {
            trigger_id: trigger.id.clone(),
            claim_id: work.claim.id.clone(),
            repo_id: connection.id.clone(),
            pr_number: number,
            observed_head: head.clone(),
        };
        let review = match run.terminal {
            Some(RunTerminal::Completed { result })
                if run.summary.origin == origin && run.summary.status == RunStatus::Completed =>
            {
                result
                    .as_str()
                    .filter(|text| !text.trim().is_empty())
                    .map(str::to_owned)
            }
            _ => None,
        };
        let Some(review) = review else {
            self.begin_post(
                &work,
                &generation,
                stop,
                post(
                    Status::Failed,
                    actor,
                    Some("The workflow did not return review text."),
                ),
            )
            .await?;
            return Ok(false);
        };
        let body = pull_request_review_comment_body(
            &review,
            &connection.repository.name_with_owner,
            f64::from(number),
            head,
        );
        if utf16::len(&body) > GH_COMMENT_BODY_MAX_LENGTH {
            self.begin_post(
                &work,
                &generation,
                stop,
                post(
                    Status::TooLong,
                    actor,
                    Some("The review exceeds GitHub's comment limit."),
                ),
            )
            .await?;
            return Ok(false);
        }
        if parse_reviewed_commit(&review).as_ref() != Some(head) {
            self.begin_post(
                &work,
                &generation,
                stop,
                post(
                    Status::Stale,
                    actor,
                    Some("The review does not identify the exact observed head."),
                ),
            )
            .await?;
            return Ok(false);
        }
        let target = reviews
            .workflow_review_target(&connection, number, stop)
            .await?;
        if target.viewer.id != actor.id {
            generation.cancel();
            let id = trigger.id.clone();
            let expected = trigger.generation;
            self.db()?
                .reserve_settlement(NormalPayload::Small)
                .await?
                .write(move |store| store.pause_pull_request_trigger(&id, expected))?
                .await?;
            return Ok(true);
        }
        if target.state != PullRequestState::Open || &target.head_ref_oid != head {
            self.begin_post(
                &work,
                &generation,
                stop,
                post(
                    Status::Stale,
                    actor,
                    Some("The pull request head or open state has changed."),
                ),
            )
            .await?;
            return Ok(false);
        }
        if let Some(url) = marked_comment_url(&target.marked_comments, &marker, actor) {
            let posted = self.posted(actor, url)?;
            self.begin_post(&work, &generation, stop, posted).await?;
            return Ok(false);
        }
        let unknown = post(
            Status::Unknown,
            actor,
            Some("GitHub has not confirmed the comment. Garcon will not send it again."),
        );
        if !self.posting_runs.borrow_mut().insert(work.run_id.clone()) {
            return Ok(true);
        }
        let _posting_run = defer(|| {
            self.posting_runs.borrow_mut().remove(&work.run_id);
        });
        if !self.begin_post(&work, &generation, stop, unknown).await? {
            return Ok(true);
        }
        if generation.is_cancelled() || stop.is_cancelled() {
            self.finish_post(
                &work,
                post(
                    Status::Failed,
                    actor,
                    Some("Posting was revoked before dispatch."),
                ),
            )
            .await?;
            return Ok(true);
        }
        let posting = generation.child_token();
        let _cancel_on_drop = posting.clone().drop_guard();
        let dispatch = reviews.post_workflow_review(
            &connection,
            &work.claim.event,
            actor.clone(),
            &review,
            &posting,
        );
        tokio::pin!(dispatch);
        let attempt = tokio::select! {
            biased;
            () = stop.cancelled() => {
                posting.cancel();
                dispatch.await
            }
            result = &mut dispatch => result,
        };
        match attempt {
            Ok(comment) => {
                self.record_posted(&work, actor, comment.url).await?;
                Ok(false)
            }
            Err(error) => {
                let code = error
                    .downcast_ref::<GitServiceError>()
                    .map(|error| error.code);
                let outcome = match code {
                    Some(GitServiceErrorCode::GH_STALE_PULL_REQUEST) => Some(post(
                        Status::Stale,
                        actor,
                        Some("The pull request changed before posting."),
                    )),
                    Some(GitServiceErrorCode::GH_MUTATION_REJECTED) => Some(post(
                        Status::Failed,
                        actor,
                        Some("GitHub refused the comment."),
                    )),
                    _ => None,
                };
                if let Some(outcome) = outcome {
                    self.finish_post(&work, outcome).await?;
                    Ok(false)
                } else {
                    Ok(true)
                }
            }
        }
    }

    async fn begin_post(
        &self,
        work: &PullRequestWorkflowPostWork,
        generation: &CancellationToken,
        stop: &CancellationToken,
        post: PullRequestReviewPost,
    ) -> ExecutorResult<bool> {
        let db = self.db()?;
        let permit = db.reserve_public(NormalPayload::Small, stop).await?;
        let signal = generation.clone();
        let stop = stop.clone();
        let (claim, run_id) = (work.claim.clone(), work.run_id.clone());
        Ok(permit
            .write(move |store| {
                if signal.is_cancelled() || stop.is_cancelled() {
                    return Ok(false);
                }
                store.begin_pull_request_workflow_post(&claim, &run_id, &post)
            })?
            .await?)
    }

    fn posted(
        &self,
        actor: &GhActorIdentity,
        url: String,
    ) -> ExecutorResult<PullRequestReviewPost> {
        Ok(PullRequestReviewPost {
            posted_at: Some(to_iso_string(self.clock.now_ms())?),
            comment_url: Some(url).filter(|url| !url.is_empty()),
            ..post(Status::Posted, actor, None)
        })
    }

    async fn record_posted(
        &self,
        work: &PullRequestWorkflowPostWork,
        actor: &GhActorIdentity,
        url: String,
    ) -> ExecutorResult<()> {
        self.finish_post(work, self.posted(actor, url)?).await
    }

    async fn finish_post(
        &self,
        work: &PullRequestWorkflowPostWork,
        post: PullRequestReviewPost,
    ) -> ExecutorResult<()> {
        let claim_id = work.claim.id.clone();
        Ok(self
            .db()?
            .reserve_settlement(NormalPayload::Small)
            .await?
            .write(move |store| store.finish_pull_request_workflow_post(&claim_id, &post))?
            .await?)
    }
}

#[cfg(test)]
mod tests {
    use garcon_contract::gh::PullRequestCommentRef;

    use super::*;

    #[test]
    fn marked_comment_lookup_needs_the_exact_actor_id_and_full_marker() {
        let approved = GhActorIdentity {
            id: "approved-id".into(),
            login: "synthetic-reviewer".into(),
        };
        let renamed = GhActorIdentity {
            login: "renamed-reviewer".into(),
            ..approved.clone()
        };
        let wrong_actor = GhActorIdentity {
            id: "different-id".into(),
            ..approved.clone()
        };
        let marker = |sha: &str| format!("<!-- garcon-review synthetic/repository#7 {sha} -->");
        let expected = marker(&"a".repeat(40));
        let comment = |id: &str, marker: String, author| PullRequestMarkedComment {
            comment: PullRequestCommentRef {
                id: id.into(),
                url: format!("https://git.example.invalid/synthetic/repository/pull/7#{id}"),
            },
            marker,
            is_minimized: false,
            author,
        };
        let mut comments = vec![
            comment("missing-author", expected.clone(), None),
            comment("same-login", expected.clone(), Some(wrong_actor)),
            comment(
                "wrong-head",
                marker(&"b".repeat(40)),
                Some(approved.clone()),
            ),
        ];
        assert_eq!(marked_comment_url(&comments, &expected, &approved), None);
        let real = comment("real-review", expected.to_ascii_uppercase(), Some(renamed));
        let url = real.comment.url.clone();
        comments.push(real);
        assert_eq!(
            marked_comment_url(&comments, &expected, &approved),
            Some(url)
        );
    }
}
