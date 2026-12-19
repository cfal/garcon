use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::{Rc, Weak},
};

use async_trait::async_trait;
use garcon_base::{reference_retention::ReferenceLease, subscription::Subscription};
use garcon_contract::{
    error_codes::ErrorCode,
    pull_request_reviews::PullRequestReviewPost,
    pull_request_trigger::{
        EnablePullRequestTriggerRequest, PausePullRequestTriggerRequest, PullRequestTriggerConfig,
        PullRequestTriggerPreviewResponse, PullRequestTriggerView,
    },
    workflows::{WorkflowRunOrigin, workflow_json_digest},
};
use garcon_http::routes::{
    pull_request_reviews_worker::ReviewRequest,
    pull_request_triggers::PullRequestTriggerRoutes,
    workflow_approval::{TriggerApprover, TriggerAuthority},
};
use garcon_interface::domain_error::{DomainError, as_domain_error};
use garcon_interface::resources::ExecutorResult;
use garcon_js::Clock;
use garcon_pull_request_reviews::{
    scanner_worker::ObservePullRequestScan, setup_worker::PullRequestReviewsRuntime,
};
use garcon_stores::{
    error::StoreResult,
    pull_request_reviews::{
        database::{NormalPayload, ReviewDb, ReviewPermit},
        errors::{review_conflict, review_storage_unavailable},
        store::PullRequestReviewStore,
        trigger_policy::{
            EligiblePull, approved_pull_request_trigger_digest, pull_request_trigger_inputs,
        },
        triggers::{
            PullRequestClaimCapacity, PullRequestClaimOutcome, PullRequestTriggerClaim,
            PullRequestTriggerGeneration, PullRequestTriggerGrant,
        },
    },
    workflows::{WorkflowJournal, records::Receipt},
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::workflows::{TriggeredWorkflowPreview, TriggeredWorkflowStart, WorkflowRunService};

mod posting;
#[cfg(test)]
mod tests;

const MAX_PREVIEW_SCAN_AGE_MS: i64 = 6 * 60_000;

fn definite_start_refusal(code: Option<ErrorCode>) -> bool {
    matches!(
        code,
        Some(
            ErrorCode::WORKFLOW_PREVIEW_CHANGED
                | ErrorCode::WORKFLOW_VALIDATION_FAILED
                | ErrorCode::WORKFLOW_NOT_FOUND
                | ErrorCode::WORKFLOW_LIMIT_REACHED
                | ErrorCode::WORKFLOW_CONFLICT
                | ErrorCode::WORKFLOW_EVALUATION_BUSY
                | ErrorCode::WORKFLOW_EVALUATION_UNAVAILABLE
        )
    )
}

pub(crate) struct PullRequestTriggers {
    reviews: Weak<PullRequestReviewsRuntime>,
    workflows: Option<Rc<WorkflowRunService>>,
    clock: Rc<dyn Clock>,
    admissions: RefCell<HashMap<String, Admission>>,
    posting_runs: RefCell<HashSet<String>>,
    authority: TriggerAuthority,
    auth_subscription: RefCell<Option<Subscription>>,
}

struct Admission {
    generation: u32,
    signal: CancellationToken,
}

struct FiringIdentity {
    receipt: Receipt,
    origin: WorkflowRunOrigin,
}

impl FiringIdentity {
    fn new(claim: &PullRequestTriggerClaim, grant: &PullRequestTriggerGrant) -> Self {
        let origin = WorkflowRunOrigin::PullRequest {
            trigger_id: claim.trigger_id.clone(),
            claim_id: claim.id.clone(),
            repo_id: grant.config.connection_id.clone(),
            pr_number: claim.event.number,
            observed_head: claim.event.head.clone(),
        };
        let receipt = Receipt {
            actor: grant.actor.clone(),
            operation_id: claim.id.clone(),
            intent_digest: workflow_json_digest(json!([
                "garcon.pull-request-start.v1",
                grant.consent_digest,
                claim.generation,
                origin,
            ])),
        };
        Self { receipt, origin }
    }

    async fn close(
        &self,
        journal: &WorkflowJournal,
        grant: &PullRequestTriggerGrant,
    ) -> ExecutorResult<PullRequestClaimOutcome> {
        let started = journal
            .close_triggered_start(
                self.receipt.clone(),
                grant.config.definition_id.clone(),
                grant.config.revision,
                self.origin.clone(),
            )
            .await?;
        Ok(match started {
            Some(recorded) => PullRequestClaimOutcome::Started(recorded.run_id),
            None => PullRequestClaimOutcome::Refused,
        })
    }

    async fn failed(
        &self,
        journal: &WorkflowJournal,
        grant: &PullRequestTriggerGrant,
        code: Option<ErrorCode>,
    ) -> ExecutorResult<PullRequestClaimOutcome> {
        if definite_start_refusal(code) {
            self.close(journal, grant).await
        } else {
            Ok(PullRequestClaimOutcome::Unknown)
        }
    }
}

impl PullRequestTriggers {
    pub(crate) fn new(
        reviews: &Rc<PullRequestReviewsRuntime>,
        workflows: Option<Rc<WorkflowRunService>>,
        clock: Rc<dyn Clock>,
        authority: TriggerAuthority,
    ) -> Rc<Self> {
        let service = Rc::new(Self {
            reviews: Rc::downgrade(reviews),
            workflows,
            clock,
            admissions: RefCell::default(),
            posting_runs: RefCell::default(),
            authority,
            auth_subscription: RefCell::default(),
        });
        service.watch_authority();
        if service.workflows.is_some() {
            reviews.bind_workflow_scan_observer(service.clone());
        }
        service
    }

    fn watch_authority(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let subscription = self.authority.on_revocation(move || {
            if let Some(service) = weak.upgrade() {
                for grant in service.admissions.borrow().values() {
                    grant.signal.cancel();
                }
            }
        });
        self.auth_subscription.replace(subscription);
    }

    fn workflows(&self) -> ExecutorResult<&WorkflowRunService> {
        self.workflows.as_deref().ok_or_else(|| {
            DomainError::new(
                ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE,
                "Workflow storage is unavailable.",
                503,
                true,
            )
            .into()
        })
    }

    fn reviews(&self) -> ExecutorResult<Rc<PullRequestReviewsRuntime>> {
        self.reviews
            .upgrade()
            .ok_or_else(|| review_storage_unavailable().into())
    }

    fn db(&self) -> ExecutorResult<Rc<ReviewDb>> {
        self.reviews()?.workflow_trigger_database()
    }

    fn current_approver(&self, access: &ReviewRequest) -> ExecutorResult<TriggerApprover> {
        access.assert_current()?;
        self.authority.capture(access.browser_principal())
    }

    fn grant_actor_current(&self, grant: &PullRequestTriggerGrant) -> bool {
        self.authority
            .is_current(&grant.actor, grant.credential_revision)
    }

    async fn retain_replacement_definition_head(
        &self,
        previous: Option<&PullRequestTriggerGrant>,
        config: &PullRequestTriggerConfig,
        signal: &CancellationToken,
    ) -> ExecutorResult<Option<ReferenceLease>> {
        if previous.is_none() {
            return Ok(None);
        }
        Ok(Some(
            self.workflows()?
                .retain_definition_head(config.definition_id.clone(), config.revision, signal)
                .await?,
        ))
    }

    async fn settle_trigger_enable(
        access: &ReviewRequest,
        permit: ReviewPermit,
        write: impl FnOnce(&PullRequestReviewStore) -> StoreResult<PullRequestTriggerView>
        + Send
        + 'static,
        definition_head: Option<ReferenceLease>,
        committed: impl FnOnce() + 'static,
    ) -> ExecutorResult<PullRequestTriggerView> {
        access
            .workspace_write(async move {
                let result = permit.write(write)?.await;
                if result.is_ok() {
                    committed();
                }
                drop(definition_head);
                result.map_err(Into::into)
            })
            .await
    }

    async fn revoke_drifted_grant(
        &self,
        captured: &PullRequestTriggerGeneration,
    ) -> ExecutorResult<()> {
        self.generation_signal(captured).cancel();
        let captured = captured.clone();
        self.db()?
            .reserve_settlement(NormalPayload::Small)
            .await?
            .write(move |store| {
                store.pause_pull_request_trigger(&captured.id, captured.generation)
            })?
            .await?;
        Ok(())
    }

    async fn read<T: Send + 'static>(
        &self,
        signal: &CancellationToken,
        payload: NormalPayload,
        read: impl FnOnce(&PullRequestReviewStore) -> StoreResult<T> + Send + 'static,
    ) -> ExecutorResult<T> {
        let db = self.db()?;
        Ok(db
            .reserve_public(payload, signal)
            .await?
            .read(read)?
            .await?)
    }

    fn generation_signal(&self, trigger: &PullRequestTriggerGeneration) -> CancellationToken {
        let mut admissions = self.admissions.borrow_mut();
        let current = admissions
            .entry(trigger.id.clone())
            .or_insert_with(|| Admission {
                generation: trigger.generation,
                signal: CancellationToken::new(),
            });
        if current.generation < trigger.generation {
            current.signal.cancel();
            *current = Admission {
                generation: trigger.generation,
                signal: CancellationToken::new(),
            };
        }
        if current.generation == trigger.generation {
            current.signal.clone()
        } else {
            let cancelled = CancellationToken::new();
            cancelled.cancel();
            cancelled
        }
    }

    async fn prepare(
        &self,
        access: &ReviewRequest,
        config: &PullRequestTriggerConfig,
    ) -> ExecutorResult<PullRequestTriggerPreviewResponse> {
        let workflows = self.workflows()?;
        let approver = self.current_approver(access)?;
        let (connection, pulls) = self
            .read(access.signal(), NormalPayload::Snapshot, {
                let config = config.clone();
                move |store| store.pull_request_trigger_preview(&config)
            })
            .await?;
        let now = self.clock.now_ms();
        let recent = connection
            .scan
            .scanned_at
            .as_deref()
            .and_then(garcon_js::clock::parse_iso_timestamp)
            .is_some_and(|scanned| {
                (0..=MAX_PREVIEW_SCAN_AGE_MS).contains(&now.saturating_sub(scanned))
            });
        if !recent {
            return Err(review_conflict(
                "Refresh the pull request list before previewing the trigger.",
            )
            .into());
        }
        let event = pulls
            .iter()
            .find(|pull| pull.exclusion.is_none())
            .map(|pull| EligiblePull {
                number: pull.number,
                head: pull.observed_head.clone(),
            })
            .unwrap_or_else(|| EligiblePull {
                number: 1,
                head: "0".repeat(40),
            });
        let inputs = pull_request_trigger_inputs(config, &connection, &event);
        let preview = workflows
            .preview_triggered(
                TriggeredWorkflowPreview {
                    definition_id: config.definition_id.clone(),
                    revision: config.revision,
                    target: config.target.clone(),
                    inputs,
                    budget: config.budget.clone(),
                },
                access.signal(),
            )
            .await?;
        self.current_approver(access)?;
        let posting_actor = if config.post_to_github {
            let number = pulls.first().map(|pull| pull.number).ok_or_else(|| {
                review_conflict("An open pull request is required to verify the posting account.")
            })?;
            let target = self
                .reviews()?
                .workflow_review_target(&connection, number, access.signal())
                .await?;
            if connection.viewer_login.as_deref() != Some(target.viewer.login.as_str()) {
                return Err(review_conflict(
                    "The GitHub account changed. Scan before approving posting.",
                )
                .into());
            }
            self.current_approver(access)?;
            Some(target.viewer)
        } else {
            None
        };
        let config_digest = approved_pull_request_trigger_digest(
            &connection,
            config,
            &preview.preview_digest,
            &approver.actor,
            approver.credential_revision,
            posting_actor.as_ref(),
        );
        Ok(PullRequestTriggerPreviewResponse {
            config_digest,
            preview,
            pulls,
            posting_actor,
        })
    }

    async fn settle(
        &self,
        claim: PullRequestTriggerClaim,
        result: PullRequestClaimOutcome,
    ) -> ExecutorResult<()> {
        Ok(self
            .db()?
            .reserve_settlement(NormalPayload::Small)
            .await?
            .write(move |store| store.settle_pull_request_claim(&claim, result))?
            .await?)
    }
}

#[async_trait(?Send)]
impl PullRequestTriggerRoutes for PullRequestTriggers {
    async fn trigger(
        &self,
        access: &ReviewRequest,
        connection_id: String,
    ) -> ExecutorResult<Option<PullRequestTriggerView>> {
        let view = self
            .read(access.signal(), NormalPayload::Small, move |store| {
                store.require_pull_request_connection(&connection_id)?;
                store.pull_request_trigger_view(&connection_id)
            })
            .await?;
        access.assert_current()?;
        Ok(view)
    }

    async fn preview(
        &self,
        access: &ReviewRequest,
        config: PullRequestTriggerConfig,
    ) -> ExecutorResult<PullRequestTriggerPreviewResponse> {
        self.prepare(access, &config).await
    }

    async fn enable(
        &self,
        access: &ReviewRequest,
        input: EnablePullRequestTriggerRequest,
    ) -> ExecutorResult<PullRequestTriggerView> {
        if input.config.post_to_github != input.confirm_github_posting {
            return Err(review_conflict(
                "Automatic GitHub posting requires separate confirmation.",
            )
            .into());
        }
        let preview = self.prepare(access, &input.config).await?;
        if preview.config_digest != input.config_digest {
            return Err(review_conflict("The approved trigger preview changed.").into());
        }
        let connection = input.config.connection_id.clone();
        let previous = self
            .read(access.signal(), NormalPayload::Small, {
                let id = connection.clone();
                move |store| store.pull_request_trigger_for_connection(&id)
            })
            .await?;
        if previous.as_ref().map(|grant| grant.generation) != input.expected_generation {
            return Err(review_conflict(
                "The connection trigger changed. Refresh before enabling.",
            )
            .into());
        }
        if previous.as_ref().is_some_and(|grant| grant.enabled) {
            return Err(review_conflict("Pause the current grant before replacing it.").into());
        }
        let definition_head = self
            .retain_replacement_definition_head(
                previous.as_ref().map(|trigger| &trigger.grant),
                &input.config,
                access.signal(),
            )
            .await?;
        let reviews = self.reviews()?;
        let db = reviews.workflow_trigger_database()?;
        let permit = db
            .reserve_public(NormalPayload::Snapshot, access.signal())
            .await?;
        let approver = self.current_approver(access)?;
        let grant = PullRequestTriggerGrant {
            config: input.config,
            plan_digest: preview.preview.preview_digest,
            consent_digest: input.config_digest,
            actor: approver.actor,
            username: approver.username,
            credential_revision: approver.credential_revision,
            posting_actor: preview.posting_actor,
        };
        Self::settle_trigger_enable(
            access,
            permit,
            move |store| {
                let trigger =
                    store.enable_pull_request_trigger(grant, input.expected_generation)?;
                store.require_pull_request_trigger_view(&trigger.id)
            },
            definition_head,
            move || reviews.request_workflow_baseline(&connection),
        )
        .await
    }

    async fn pause(
        &self,
        access: &ReviewRequest,
        input: PausePullRequestTriggerRequest,
    ) -> ExecutorResult<PullRequestTriggerView> {
        let db = self.db()?;
        let permit = db
            .reserve_public(NormalPayload::Small, access.signal())
            .await?;
        self.current_approver(access)?;
        let expected = PullRequestTriggerGeneration {
            id: input.trigger_id,
            generation: input.expected_generation,
        };
        if let Some(active) = self.admissions.borrow().get(&expected.id)
            && active.generation == expected.generation
        {
            active.signal.cancel();
        }
        let revoked = expected.clone();
        let view = permit
            .write(move |store| {
                store.pause_pull_request_trigger(&revoked.id, revoked.generation)?;
                store.require_pull_request_trigger_view(&revoked.id)
            })?
            .await?;
        self.generation_signal(&expected).cancel();
        Ok(view)
    }

    async fn workflow_post(
        &self,
        access: &ReviewRequest,
        run_id: String,
    ) -> ExecutorResult<Option<PullRequestReviewPost>> {
        let post = self
            .read(access.signal(), NormalPayload::Small, move |store| {
                store.workflow_post_for_run(&run_id)
            })
            .await?;
        access.assert_current()?;
        Ok(post)
    }

    async fn abandon_workflow_post(
        &self,
        access: &ReviewRequest,
        run_id: String,
    ) -> ExecutorResult<PullRequestReviewPost> {
        let db = self.db()?;
        let permit = db
            .reserve_public(NormalPayload::Small, access.signal())
            .await?;
        self.current_approver(access)?;
        if self.posting_runs.borrow().contains(&run_id) {
            return Err(review_conflict(
                "The comment is still being sent. Wait before abandoning it.",
            )
            .into());
        }
        let now = self.clock.now_ms();
        Ok(permit
            .write(move |store| store.abandon_pull_request_workflow_post(&run_id, now))?
            .await?)
    }
}

#[async_trait(?Send)]
impl ObservePullRequestScan for PullRequestTriggers {
    async fn observe_scan(
        &self,
        connection_id: &str,
        captured: PullRequestTriggerGeneration,
        scanned_at: &str,
        stop: &CancellationToken,
    ) -> ExecutorResult<()> {
        let workflows = self.workflows()?;
        let (trigger, pending, latest) = self
            .read(stop, NormalPayload::Small, {
                let captured = captured.clone();
                move |store| {
                    Ok((
                        store.require_pull_request_trigger(&captured.id)?,
                        store.pending_pull_request_claim(&captured)?,
                        store.latest_pull_request_run(&captured.id)?,
                    ))
                }
            })
            .await?;
        if trigger.generation != captured.generation {
            return Ok(());
        }
        let recovering = pending.is_some();
        let recovery = if let Some(pending) = pending {
            let identity = FiringIdentity::new(&pending, &trigger.grant);
            match identity.close(&workflows.journal, &trigger.grant).await {
                Ok(outcome) => self.settle(pending, outcome).await,
                Err(error) => Err(error),
            }
        } else {
            Ok(())
        };
        if trigger.enabled && !self.grant_actor_current(&trigger.grant) {
            return self.revoke_drifted_grant(&captured).await;
        }
        let posting = self
            .waiting_for_post(&trigger, connection_id, scanned_at, stop)
            .await;
        if !trigger.enabled {
            recovery?;
            return posting.map(|_| ());
        }
        if !self.grant_actor_current(&trigger.grant) {
            return self.revoke_drifted_grant(&captured).await;
        }
        let generation = self.generation_signal(&captured);
        if generation.is_cancelled() || stop.is_cancelled() {
            return Ok(());
        }
        let previous_active = if let Some(run) = latest {
            workflows.journal.blocks_pr_trigger_claim(run).await
        } else {
            Ok(false)
        };
        let capacity = if !recovering
            && matches!(posting, Ok(false))
            && matches!(previous_active, Ok(false))
        {
            PullRequestClaimCapacity::Available
        } else {
            PullRequestClaimCapacity::ObserveOnly
        };
        let db = self.db()?;
        let permit = db.reserve_public(NormalPayload::Snapshot, stop).await?;
        if generation.is_cancelled() || stop.is_cancelled() {
            return Ok(());
        }
        let (connection_id, scanned_at) = (connection_id.to_owned(), scanned_at.to_owned());
        let work_signal = generation.child_token();
        let _cancel_on_drop = work_signal.clone().drop_guard();
        let durable_signal = work_signal.clone();
        let scan_stop = stop.clone();
        let next = permit
            .write(move |store| {
                if durable_signal.is_cancelled() || scan_stop.is_cancelled() {
                    return Ok(None);
                }
                let Some(claim) = store.observe_pull_request_trigger(
                    &connection_id,
                    &scanned_at,
                    &captured,
                    capacity,
                )?
                else {
                    return Ok(None);
                };
                let context = store.pull_request_claim_context(&claim, &scanned_at)?;
                Ok(Some((claim, context)))
            })?
            .await?;
        recovery?;
        posting?;
        previous_active?;
        let Some((claim, context)) = next else {
            return Ok(());
        };
        let Some((grant, connection)) =
            context.filter(|_| !work_signal.is_cancelled() && !stop.is_cancelled())
        else {
            return self.settle(claim, PullRequestClaimOutcome::Refused).await;
        };
        let start = FiringIdentity::new(&claim, &grant);
        let inputs = pull_request_trigger_inputs(&grant.config, &connection, &claim.event);
        let request = TriggeredWorkflowStart {
            launch: TriggeredWorkflowPreview {
                definition_id: grant.config.definition_id.clone(),
                revision: grant.config.revision,
                target: grant.config.target.clone(),
                inputs,
                budget: grant.config.budget.clone(),
            },
            preview_digest: grant.plan_digest.clone(),
            actor: grant.actor.clone(),
            actor_username: grant.username.clone(),
            origin: start.origin.clone(),
            receipt: start.receipt.clone(),
        };
        let dispatch = workflows.start_triggered(request, &work_signal);
        tokio::pin!(dispatch);
        let result = tokio::select! {
            biased;
            () = stop.cancelled() => {
                work_signal.cancel();
                dispatch.await
            }
            result = &mut dispatch => result,
        };
        let settled = match result {
            Ok(run) => PullRequestClaimOutcome::Started(run.run_id),
            Err(error) => {
                let code = as_domain_error(error.as_ref()).map(|error| error.code);
                let outcome = start.failed(&workflows.journal, &grant, code).await?;
                if outcome == PullRequestClaimOutcome::Refused
                    && matches!(
                        code,
                        Some(ErrorCode::WORKFLOW_PREVIEW_CHANGED | ErrorCode::WORKFLOW_NOT_FOUND)
                    )
                {
                    generation.cancel();
                    let trigger_id = claim.trigger_id.clone();
                    let current = claim.generation;
                    let permit = db.reserve_settlement(NormalPayload::Small).await?;
                    let _ = permit
                        .write(move |store| store.pause_pull_request_trigger(&trigger_id, current))?
                        .await;
                }
                outcome
            }
        };
        self.settle(claim, settled).await
    }
}
