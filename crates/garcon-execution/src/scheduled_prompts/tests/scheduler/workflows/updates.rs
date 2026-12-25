use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use garcon_base::reference_retention::ReferenceLease;
use garcon_contract::{
    error_codes::ErrorCode,
    js_safe_u64::JsSafeU64,
    scheduled_prompts::*,
    workflows::{
        WorkflowBudget, WorkflowPreviewResponse, WorkflowSemanticsVersion, workflow_json_digest,
    },
};
use garcon_interface::{domain_error::DomainError, resources::ExecutorResult};
use garcon_js::{Clock, date_parse::date_parse};
use garcon_stores::scheduled_prompts::store::{
    ScheduledPromptDomainError, ScheduledPromptStore, ScheduledPromptStoreOptions,
    ScheduledPromptWriteError, WorkflowScheduleGrant, next_run_at,
};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::super::{
    FIRST, FaultingWriter, Fixture, REMOTE, SECOND, WriteFault, definition, uncertain_fixture,
};
use super::{PROVIDER, THIRD, WorkflowDispatch, approver, bind, config, enroll, remaining};
use crate::scheduled_prompts::scheduler::*;

struct UpdateDispatch {
    plan: Cell<u8>,
    revoked: Cell<bool>,
    hold: Cell<bool>,
    entered: Notify,
    proceed: Notify,
    preview_error: RefCell<Option<(ErrorCode, &'static str, u16)>>,
    provider: RefCell<String>,
    action_executor: RefCell<String>,
    previews: Cell<usize>,
    head_revision: Cell<Option<u32>>,
    retain_hold: Cell<bool>,
    retain_entered: Notify,
    retain_proceed: Notify,
    retains: Cell<usize>,
    active_guards: Rc<Cell<usize>>,
}

impl Default for UpdateDispatch {
    fn default() -> Self {
        Self {
            plan: Cell::default(),
            revoked: Cell::default(),
            hold: Cell::default(),
            entered: Notify::new(),
            proceed: Notify::new(),
            preview_error: RefCell::default(),
            provider: RefCell::new(PROVIDER.into()),
            action_executor: RefCell::new(REMOTE.into()),
            previews: Cell::default(),
            head_revision: Cell::default(),
            retain_hold: Cell::default(),
            retain_entered: Notify::new(),
            retain_proceed: Notify::new(),
            retains: Cell::default(),
            active_guards: Rc::new(Cell::default()),
        }
    }
}

#[async_trait::async_trait(?Send)]
impl ScheduledWorkflowDispatch for UpdateDispatch {
    fn assert_approver(&self, _: &str, _: Option<u64>) -> ExecutorResult<()> {
        if self.revoked.get() {
            return Err(DomainError::new(
                ErrorCode::WORKFLOW_CONFLICT,
                "Synthetic approver revoked",
                409,
                false,
            )
            .into());
        }
        Ok(())
    }

    async fn missing_workflows(&self, _: Vec<String>) -> ExecutorResult<Vec<String>> {
        Ok(Vec::new())
    }

    async fn preview(
        &self,
        config: &WorkflowScheduleConfig,
        _: &CancellationToken,
    ) -> ExecutorResult<WorkflowPreviewResponse> {
        self.previews.set(self.previews.get() + 1);
        if self.hold.get() {
            self.entered.notify_one();
            self.proceed.notified().await;
        }
        if let Some((code, message, status)) = *self.preview_error.borrow() {
            return Err(DomainError::new(code, message, status, false).into());
        }
        let executor = self.action_executor.borrow().clone();
        let provider = self.provider.borrow().clone();
        Ok(WorkflowPreviewResponse {
            preview_digest: format!("synthetic-plan-{}", self.plan.get()),
            bundle_digest: "synthetic-bundle".into(),
            inputs_digest: "synthetic-inputs".into(),
            semantics_version: WorkflowSemanticsVersion::Monty.as_str().into(),
            actions: vec![
                serde_json::from_value(json!({
                    "actionId": "synthetic-action", "kind": "agent", "executorId": executor,
                    "apiProviderId": provider, "inherited": [], "maxActivations": 1,
                }))
                .unwrap(),
            ],
            controller_actions: garcon_contract::workflows::WorkflowControllerActions::workspace(),
            requires_bypass_confirmation: false,
            budget: config.budget.clone(),
            diagnostics: vec![],
        })
    }

    async fn retain_pinned_revision(
        &self,
        _: &WorkflowScheduleConfig,
        _: &CancellationToken,
    ) -> ExecutorResult<ReferenceLease> {
        Ok(ReferenceLease::new(|| {}))
    }

    async fn retain_update_head(
        &self,
        config: &WorkflowScheduleConfig,
        _: &CancellationToken,
    ) -> ExecutorResult<ReferenceLease> {
        self.retains.set(self.retains.get() + 1);
        if self.retain_hold.get() {
            self.retain_entered.notify_one();
            self.retain_proceed.notified().await;
        }
        if let Some(head) = self.head_revision.get()
            && head != config.revision
        {
            return Err(DomainError::new(
                ErrorCode::WORKFLOW_CONFLICT,
                "The proposed workflow save is no longer the latest save.",
                409,
                false,
            )
            .into());
        }
        let active = self.active_guards.clone();
        active.set(active.get() + 1);
        Ok(ReferenceLease::new(move || {
            active.set(active.get().saturating_sub(1));
        }))
    }

    async fn start(
        &self,
        _: WorkflowScheduleGrant,
        _: String,
        _: String,
        _: &CancellationToken,
    ) -> ExecutorResult<String> {
        Ok("synthetic-run".into())
    }

    async fn close_interrupted(
        &self,
        _: &WorkflowScheduleGrant,
        _: &str,
        _: &str,
    ) -> ExecutorResult<Option<String>> {
        Ok(None)
    }
}

fn update_request(
    id: &str,
    expected_revision: u64,
    expected_workflow_revision: u32,
    config: WorkflowScheduleConfig,
) -> PreviewWorkflowScheduleUpdateRequest {
    PreviewWorkflowScheduleUpdateRequest {
        id: id.into(),
        expected_revision: JsSafeU64::new(expected_revision).unwrap(),
        expected_workflow_revision,
        config,
    }
}

fn update_payload(
    request: &PreviewWorkflowScheduleUpdateRequest,
    config_digest: String,
) -> UpdateWorkflowScheduleRequest {
    UpdateWorkflowScheduleRequest {
        id: request.id.clone(),
        expected_revision: request.expected_revision,
        expected_workflow_revision: request.expected_workflow_revision,
        config: request.config.clone(),
        config_digest,
    }
}

fn proposed(revision: u32, max_firings: u32) -> WorkflowScheduleConfig {
    let mut config = config(max_firings);
    config.revision = revision;
    config
}

fn proposed_at(first_run_at_utc: &str, revision: u32, max_firings: u32) -> WorkflowScheduleConfig {
    let mut config = proposed(revision, max_firings);
    let ScheduledPromptScheduleInput::Recurring(schedule) = &mut config.schedule else {
        panic!("synthetic workflow schedule must be recurring");
    };
    schedule.first_run_at_utc = first_run_at_utc.into();
    config
}

fn once_config(run_at_utc: &str, revision: u32, max_firings: u32) -> WorkflowScheduleConfig {
    let mut config = proposed(revision, max_firings);
    config.schedule = ScheduledPromptScheduleInput::Once(OneOffScheduleInput {
        run_at_utc: run_at_utc.into(),
    });
    config
}

async fn enroll_config(
    f: &Fixture,
    config: WorkflowScheduleConfig,
) -> ExecutorResult<ScheduledPromptCreationResult> {
    let signal = CancellationToken::new();
    let preview = f
        .scheduler
        .preview_workflow_schedule(config.clone(), &signal)
        .await?;
    f.scheduler
        .create_workflow_schedule_checked(
            CreateWorkflowScheduleRequest {
                config,
                config_digest: preview.config_digest,
                expected_revision: JsSafeU64::new(f.store.revision()).unwrap(),
            },
            approver(),
            &signal,
            || Ok(()),
        )
        .await
}

async fn preview_update(
    f: &Fixture,
    request: PreviewWorkflowScheduleUpdateRequest,
) -> ExecutorResult<WorkflowSchedulePreviewResponse> {
    f.scheduler
        .preview_workflow_schedule_update(request, &CancellationToken::new())
        .await
}

async fn put_update(
    f: &Fixture,
    request: PreviewWorkflowScheduleUpdateRequest,
    config_digest: String,
) -> ExecutorResult<ScheduledPromptCreationResult> {
    f.scheduler
        .update_workflow_schedule_checked(
            update_payload(&request, config_digest),
            approver(),
            &CancellationToken::new(),
            || Ok(()),
        )
        .await
}

fn scheduled_error<'a>(
    error: &'a (dyn std::error::Error + 'static),
) -> &'a ScheduledPromptDomainError {
    error.downcast_ref::<ScheduledPromptDomainError>().unwrap()
}

fn domain_error<'a>(error: &'a (dyn std::error::Error + 'static)) -> &'a DomainError {
    error.downcast_ref::<DomainError>().unwrap()
}

fn prompt_jobs(f: &Fixture) -> usize {
    f.cron
        .jobs
        .borrow()
        .iter()
        .filter(|job| matches!(job.schedule, CronSchedule::UtcInstant(_)))
        .count()
}

fn all_prompt_jobs_stopped(f: &Fixture) -> bool {
    f.cron
        .jobs
        .borrow()
        .iter()
        .filter(|job| matches!(job.schedule, CronSchedule::UtcInstant(_)))
        .all(|job| job.stopped.get())
}

#[tokio::test]
async fn workflow_update_preview_binds_a_domain_separated_digest_and_put_requires_fresh_consent() {
    let f = Fixture::new().await;
    let _dispatch: Rc<WorkflowDispatch> = bind(&f);
    let id = enroll(&f, 3).await;
    let before_revision = f.store.revision();
    let before_prompt = f.store.get(&id).unwrap();
    let before_grant = f.store.workflow_grant(&id).unwrap();
    let old_job = f.cron.at(FIRST);
    let mut proposed = proposed(4, 3);
    proposed.inputs.insert("key".into(), json!("updated"));
    proposed.budget = WorkflowBudget { max_launches: 2 };
    proposed.target.project_path = "/synthetic/updated".into();
    let signal = CancellationToken::new();
    let create_preview = f
        .scheduler
        .preview_workflow_schedule(proposed.clone(), &signal)
        .await
        .unwrap();
    let request = update_request(&id, before_revision, 3, proposed.clone());
    let preview = f
        .scheduler
        .preview_workflow_schedule_update(request.clone(), &signal)
        .await
        .unwrap();
    let base = WorkflowScheduleGrant::digest(&proposed, &preview.preview.preview_digest);
    assert_ne!(preview.config_digest, base);
    assert_ne!(preview.config_digest, create_preview.config_digest);
    assert_eq!(
        preview.config_digest,
        workflow_json_digest(json!([
            "workflow-schedule-update-v1",
            id.clone(),
            before_revision,
            3u32,
            base.clone(),
        ]))
    );
    assert_eq!(preview.preview.preview_digest, "synthetic-plan-0");
    assert_eq!(f.store.revision(), before_revision);
    assert_eq!(f.store.get(&id).unwrap(), before_prompt);
    assert_eq!(f.store.workflow_grant(&id).unwrap(), before_grant);

    let error = f
        .scheduler
        .update_workflow_schedule_checked(
            update_payload(&request, create_preview.config_digest),
            approver(),
            &signal,
            || Ok(()),
        )
        .await
        .unwrap_err();
    assert_eq!(
        scheduled_error(error.as_ref()).code,
        "SCHEDULED_PROMPT_VALIDATION_FAILED"
    );
    assert_eq!(scheduled_error(error.as_ref()).status, 400);
    assert_eq!(f.store.revision(), before_revision);
    assert_eq!(f.store.get(&id).unwrap(), before_prompt);
    assert_eq!(f.store.workflow_grant(&id).unwrap(), before_grant);

    let mut different_config = request.clone();
    different_config.config.revision = 5;
    let error = f
        .scheduler
        .update_workflow_schedule_checked(
            update_payload(&different_config, preview.config_digest.clone()),
            approver(),
            &signal,
            || Ok(()),
        )
        .await
        .unwrap_err();
    assert_eq!(
        scheduled_error(error.as_ref()).code,
        "SCHEDULED_PROMPT_VALIDATION_FAILED"
    );
    assert_eq!(f.store.revision(), before_revision);

    let updated = f
        .scheduler
        .update_workflow_schedule_checked(
            update_payload(&request, preview.config_digest.clone()),
            approver(),
            &signal,
            || Ok(()),
        )
        .await
        .unwrap();
    let prompt = updated.scheduled_prompt;
    assert_eq!(prompt.id, id);
    assert!(prompt.enabled);
    assert_eq!(prompt.created_at, before_prompt.created_at);
    assert_eq!(prompt.name, before_prompt.name);
    assert_eq!(prompt.prompt, before_prompt.prompt);
    assert_eq!(prompt.schedule, before_prompt.schedule);
    let ScheduledPromptTarget::PublishedWorkflow(target) = &prompt.target else {
        panic!("updated schedule must keep its published workflow target");
    };
    assert_eq!(target.definition_id, "synthetic-workflow");
    assert_eq!(target.revision, 4);
    assert_eq!(target.inputs.get("key"), Some(&json!("updated")));
    assert_eq!(target.budget.max_launches, 2);
    assert_eq!(target.target.project_path, "/synthetic/updated");
    assert_eq!(target.remaining_firings, 3);
    assert_eq!(updated.snapshot.revision, before_revision + 1);
    assert_eq!(f.store.revision(), before_revision + 1);
    assert_eq!(f.store.get(&id).unwrap(), prompt);
    let grant = f.store.workflow_grant(&id).unwrap();
    assert_eq!(grant.config.revision, 4);
    assert_eq!(grant.config.inputs.get("key"), Some(&json!("updated")));
    assert_eq!(grant.config.budget.max_launches, 2);
    assert_eq!(grant.config.max_firings, 3);
    assert_eq!(grant.plan_digest, "synthetic-plan-0");
    assert_eq!(grant.config_digest, base);
    assert!(grant.matches(&prompt));
    assert_eq!(grant.actor, "account:synthetic-owner");
    assert_eq!(grant.username.as_deref(), Some("synthetic-user"));
    assert_eq!(grant.credential_revision, Some(7));
    assert_eq!(
        f.invalidations.borrow().last(),
        Some(&ScheduledPromptsInvalidationReason::Updated)
    );
    assert!(old_job.stopped.get());
    let new_job = f.cron.at(FIRST);
    assert!(!new_job.stopped.get());
    assert!(!Rc::ptr_eq(&old_job, &new_job));

    let replay = f
        .scheduler
        .update_workflow_schedule_checked(
            update_payload(&request, preview.config_digest.clone()),
            approver(),
            &signal,
            || Ok(()),
        )
        .await
        .unwrap_err();
    assert_eq!(
        scheduled_error(replay.as_ref()).code,
        "SCHEDULED_PROMPT_REVISION_CONFLICT"
    );
    assert_eq!(scheduled_error(replay.as_ref()).status, 409);
    assert!(scheduled_error(replay.as_ref()).retryable);
    assert_eq!(f.store.revision(), before_revision + 1);
    assert_eq!(f.store.get(&id).unwrap(), prompt);

    let refreshed = update_request(&id, f.store.revision(), 4, proposed);
    let old_digest_replay = f
        .scheduler
        .update_workflow_schedule_checked(
            update_payload(&refreshed, preview.config_digest),
            approver(),
            &signal,
            || Ok(()),
        )
        .await
        .unwrap_err();
    assert_eq!(
        scheduled_error(old_digest_replay.as_ref()).code,
        "SCHEDULED_PROMPT_VALIDATION_FAILED"
    );
    assert_eq!(scheduled_error(old_digest_replay.as_ref()).status, 400);
    assert_eq!(f.store.revision(), before_revision + 1);
}

#[tokio::test]
async fn workflow_update_rejects_missing_stale_and_locked_schedules_before_previewing() {
    let f = Fixture::new().await;
    let _dispatch: Rc<WorkflowDispatch> = bind(&f);
    let id = enroll(&f, 3).await;
    let before_revision = f.store.revision();
    let before_prompt = f.store.get(&id).unwrap();
    let before_grant = f.store.workflow_grant(&id).unwrap();
    let valid = update_request(&id, before_revision, 3, proposed_at(FIRST, 4, 3));

    let missing = update_request(
        "missing-schedule",
        before_revision,
        3,
        proposed_at(FIRST, 4, 3),
    );
    for error in [
        preview_update(&f, missing.clone()).await.unwrap_err(),
        put_update(&f, missing, "synthetic-digest".into())
            .await
            .unwrap_err(),
    ] {
        assert_eq!(
            scheduled_error(error.as_ref()).code,
            "SCHEDULED_PROMPT_NOT_FOUND"
        );
        assert_eq!(scheduled_error(error.as_ref()).status, 404);
    }

    let stale_workflow = update_request(&id, before_revision, 2, proposed_at(FIRST, 4, 3));
    for error in [
        preview_update(&f, stale_workflow.clone())
            .await
            .unwrap_err(),
        put_update(&f, stale_workflow, "synthetic-digest".into())
            .await
            .unwrap_err(),
    ] {
        assert_eq!(
            scheduled_error(error.as_ref()).code,
            "SCHEDULED_PROMPT_REVISION_CONFLICT"
        );
        assert_eq!(scheduled_error(error.as_ref()).status, 409);
        assert!(scheduled_error(error.as_ref()).retryable);
    }

    let stale_collection = update_request(&id, 0, 3, proposed_at(FIRST, 4, 3));
    let error = preview_update(&f, stale_collection).await.unwrap_err();
    assert_eq!(
        scheduled_error(error.as_ref()).code,
        "SCHEDULED_PROMPT_REVISION_CONFLICT"
    );
    assert_eq!(scheduled_error(error.as_ref()).status, 409);
    assert!(scheduled_error(error.as_ref()).retryable);

    let mut locked_cases = Vec::new();
    let mut changed_definition = proposed_at(FIRST, 4, 3);
    changed_definition.definition_id = "other-workflow".into();
    locked_cases.push(changed_definition);
    let mut changed_name = proposed_at(FIRST, 4, 3);
    changed_name.name = Some("Changed".into());
    locked_cases.push(changed_name);
    locked_cases.push(once_config(FIRST, 4, 1));
    let mut changed_interval = proposed_at(FIRST, 4, 3);
    if let ScheduledPromptScheduleInput::Recurring(schedule) = &mut changed_interval.schedule {
        schedule.interval_minutes = 30;
    }
    locked_cases.push(changed_interval);
    let mut changed_end = proposed_at(FIRST, 4, 3);
    if let ScheduledPromptScheduleInput::Recurring(schedule) = &mut changed_end.schedule {
        schedule.end_at_utc = Some("2030-01-02T00:00:00.000Z".into());
    }
    locked_cases.push(changed_end);
    locked_cases.push(proposed_at(SECOND, 4, 3));
    locked_cases.push(proposed_at(FIRST, 4, 4));
    locked_cases.push(proposed_at(FIRST, 4, 2));
    for locked in locked_cases {
        let error = preview_update(&f, update_request(&id, before_revision, 3, locked))
            .await
            .unwrap_err();
        assert_eq!(
            scheduled_error(error.as_ref()).code,
            "SCHEDULED_PROMPT_VALIDATION_FAILED"
        );
        assert_eq!(scheduled_error(error.as_ref()).status, 400);
    }
    assert_eq!(f.store.revision(), before_revision);
    assert_eq!(f.store.get(&id).unwrap(), before_prompt);
    assert_eq!(f.store.workflow_grant(&id).unwrap(), before_grant);

    let preview = preview_update(&f, valid.clone()).await.unwrap();
    let ordinary = f
        .scheduler
        .create(before_revision, &definition(SECOND))
        .await
        .unwrap()
        .scheduled_prompt;
    assert_eq!(f.store.revision(), before_revision + 1);
    let error = put_update(&f, valid, preview.config_digest)
        .await
        .unwrap_err();
    assert_eq!(
        scheduled_error(error.as_ref()).code,
        "SCHEDULED_PROMPT_REVISION_CONFLICT"
    );
    assert_eq!(f.store.get(&id).unwrap(), before_prompt);
    assert_eq!(f.store.workflow_grant(&id).unwrap(), before_grant);

    let error = preview_update(
        &f,
        update_request(
            &ordinary.id,
            f.store.revision(),
            1,
            proposed_at(FIRST, 4, 1),
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(
        scheduled_error(error.as_ref()).code,
        "WORKFLOW_VALIDATION_FAILED"
    );
    assert_eq!(scheduled_error(error.as_ref()).status, 400);
}

#[tokio::test]
async fn workflow_update_preserves_paused_past_due_schedules_and_allows_current_minute_anchors() {
    let f = Fixture::new().await;
    let _dispatch: Rc<WorkflowDispatch> = bind(&f);
    let id = enroll(&f, 3).await;
    let initial_job = f.cron.at(FIRST);
    f.scheduler
        .set_enabled(SetScheduledPromptEnabledRequest {
            id: id.clone(),
            enabled: false,
            expected_revision: f.store.revision(),
        })
        .await
        .unwrap();
    assert!(initial_job.stopped.get());
    let jobs_after_pause = prompt_jobs(&f);
    f.time(SECOND);
    let snapshot = f.scheduler.snapshot_after_reconciliation().await.unwrap();
    assert_eq!(snapshot.revision, 2);
    assert!(!f.store.get(&id).unwrap().enabled);
    assert_eq!(next_run_at(&f.store.get(&id).unwrap().schedule), FIRST);
    let mut proposed = proposed_at(FIRST, 4, 3);
    proposed.inputs.insert("key".into(), json!("paused-update"));
    let request = update_request(&id, f.store.revision(), 3, proposed);
    let preview = preview_update(&f, request.clone()).await.unwrap();
    let updated = put_update(&f, request, preview.config_digest)
        .await
        .unwrap();
    assert!(!updated.scheduled_prompt.enabled);
    assert_eq!(next_run_at(&updated.scheduled_prompt.schedule), FIRST);
    assert_eq!(f.store.revision(), 3);
    assert_eq!(prompt_jobs(&f), jobs_after_pause);
    assert!(all_prompt_jobs_stopped(&f));
    let enabled = f
        .scheduler
        .set_enabled_from_browser_checked(
            SetScheduledPromptEnabledRequest {
                id: id.clone(),
                enabled: true,
                expected_revision: f.store.revision(),
            },
            &CancellationToken::new(),
            || Ok(()),
        )
        .await
        .unwrap();
    assert!(enabled.prompts[0].enabled);
    assert_eq!(next_run_at(&enabled.prompts[0].schedule), THIRD);
    assert!(!f.cron.at(THIRD).stopped.get());

    let once_fixture = Fixture::new().await;
    let _once_dispatch: Rc<WorkflowDispatch> = bind(&once_fixture);
    let once = enroll_config(&once_fixture, once_config(FIRST, 3, 1))
        .await
        .unwrap()
        .scheduled_prompt;
    once_fixture
        .scheduler
        .set_enabled(SetScheduledPromptEnabledRequest {
            id: once.id.clone(),
            enabled: false,
            expected_revision: once_fixture.store.revision(),
        })
        .await
        .unwrap();
    once_fixture.time(SECOND);
    once_fixture
        .scheduler
        .snapshot_after_reconciliation()
        .await
        .unwrap();
    let mut once_proposed = once_config(FIRST, 4, 1);
    once_proposed
        .inputs
        .insert("key".into(), json!("paused-once"));
    let once_request = update_request(&once.id, once_fixture.store.revision(), 3, once_proposed);
    let once_preview = preview_update(&once_fixture, once_request.clone())
        .await
        .unwrap();
    let once_updated = put_update(&once_fixture, once_request, once_preview.config_digest)
        .await
        .unwrap();
    assert!(!once_updated.scheduled_prompt.enabled);
    assert_eq!(next_run_at(&once_updated.scheduled_prompt.schedule), FIRST);
    assert!(all_prompt_jobs_stopped(&once_fixture));

    let current = Fixture::new().await;
    let _current_dispatch: Rc<WorkflowDispatch> = bind(&current);
    let current_id = enroll(&current, 3).await;
    current.time(FIRST);
    let creation_error = current
        .scheduler
        .preview_workflow_schedule(config(1), &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(
        scheduled_error(creation_error.as_ref()).code,
        "SCHEDULED_PROMPT_VALIDATION_FAILED"
    );
    let current_request = update_request(
        &current_id,
        current.store.revision(),
        3,
        proposed_at(FIRST, 4, 3),
    );
    let current_preview = preview_update(&current, current_request.clone())
        .await
        .unwrap();
    let current_updated = put_update(&current, current_request, current_preview.config_digest)
        .await
        .unwrap();
    assert!(current_updated.scheduled_prompt.enabled);
    assert_eq!(
        next_run_at(&current_updated.scheduled_prompt.schedule),
        FIRST
    );
    assert!(!current.cron.at(FIRST).stopped.get());
}

#[tokio::test]
async fn workflow_update_refuses_spent_and_pending_schedules_without_resetting_quota() {
    let f = Fixture::new().await;
    let _dispatch: Rc<WorkflowDispatch> = bind(&f);
    let id = enroll(&f, 1).await;
    f.time(FIRST);
    (f.cron.at(FIRST).callback)().await;
    assert_eq!(remaining(&f, &id), 0);
    assert!(!f.store.get(&id).unwrap().enabled);
    let spent_revision = f.store.revision();
    let spent_prompt = f.store.get(&id).unwrap();
    let spent_grant = f.store.workflow_grant(&id).unwrap();
    for max_firings in [1, 0] {
        let spent = update_request(&id, spent_revision, 3, proposed_at(FIRST, 4, max_firings));
        let error = preview_update(&f, spent.clone()).await.unwrap_err();
        assert_eq!(
            scheduled_error(error.as_ref()).code,
            "SCHEDULED_PROMPT_VALIDATION_FAILED"
        );
        assert_eq!(scheduled_error(error.as_ref()).status, 400);
        assert!(
            scheduled_error(error.as_ref())
                .message
                .contains("no remaining firings")
        );
        let error = put_update(&f, spent, "synthetic-digest".into())
            .await
            .unwrap_err();
        assert_eq!(
            scheduled_error(error.as_ref()).code,
            "SCHEDULED_PROMPT_VALIDATION_FAILED"
        );
        assert!(
            scheduled_error(error.as_ref())
                .message
                .contains("no remaining firings")
        );
    }
    assert_eq!(f.store.revision(), spent_revision);
    assert_eq!(f.store.get(&id).unwrap(), spent_prompt);
    assert_eq!(f.store.workflow_grant(&id).unwrap(), spent_grant);

    let pending = Fixture::new().await;
    let _pending_dispatch: Rc<WorkflowDispatch> = bind(&pending);
    let pending_id = enroll(&pending, 3).await;
    pending
        .store
        .claim_occurrence(&pending_id, FIRST)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(remaining(&pending, &pending_id), 2);
    assert_eq!(
        next_run_at(&pending.store.get(&pending_id).unwrap().schedule),
        SECOND
    );
    let pending_revision = pending.store.revision();
    let pending_prompt = pending.store.get(&pending_id).unwrap();
    let pending_grant = pending.store.workflow_grant(&pending_id).unwrap();
    let request = update_request(&pending_id, pending_revision, 3, proposed_at(SECOND, 4, 2));
    let error = preview_update(&pending, request.clone()).await.unwrap_err();
    assert_eq!(scheduled_error(error.as_ref()).code, "WORKFLOW_CONFLICT");
    assert_eq!(scheduled_error(error.as_ref()).status, 409);
    assert!(
        scheduled_error(error.as_ref())
            .message
            .contains("pending firing")
    );
    let error = put_update(&pending, request, "synthetic-digest".into())
        .await
        .unwrap_err();
    assert_eq!(scheduled_error(error.as_ref()).code, "WORKFLOW_CONFLICT");
    assert_eq!(scheduled_error(error.as_ref()).status, 409);
    assert_eq!(pending.store.revision(), pending_revision);
    assert_eq!(pending.store.get(&pending_id).unwrap(), pending_prompt);
    assert_eq!(
        pending.store.workflow_grant(&pending_id).unwrap(),
        pending_grant
    );
}

#[tokio::test]
async fn workflow_update_propagates_program_errors_without_conflating_locked_fields() {
    let f = Fixture::new().await;
    let dispatch = Rc::new(UpdateDispatch::default());
    assert!(f.scheduler.bind_workflow_dispatch(dispatch.clone()));
    let id = enroll(&f, 3).await;
    let before_revision = f.store.revision();
    let before_prompt = f.store.get(&id).unwrap();
    let before_grant = f.store.workflow_grant(&id).unwrap();
    let request = update_request(&id, before_revision, 3, proposed_at(FIRST, 4, 3));
    for (code, message, status) in [
        (
            ErrorCode::WORKFLOW_NOT_FOUND,
            "The published revision does not exist.",
            404u16,
        ),
        (
            ErrorCode::WORKFLOW_CONFLICT,
            "An unattended workflow must use approved non-bypass settings and cannot widen agent permissions.",
            409u16,
        ),
    ] {
        *dispatch.preview_error.borrow_mut() = Some((code, message, status));
        let previews_before = dispatch.previews.get();
        let error = preview_update(&f, request.clone()).await.unwrap_err();
        let error = domain_error(error.as_ref());
        assert_eq!(error.code, code);
        assert_eq!(error.message, message);
        assert_eq!(error.status, status);
        assert_eq!(dispatch.previews.get(), previews_before + 1);
        let error = put_update(&f, request.clone(), "synthetic-digest".into())
            .await
            .unwrap_err();
        let error = domain_error(error.as_ref());
        assert_eq!(error.code, code);
        assert_eq!(error.message, message);
        assert_eq!(error.status, status);
    }
    let mut locked = request.clone();
    if let ScheduledPromptScheduleInput::Recurring(schedule) = &mut locked.config.schedule {
        schedule.interval_minutes = 30;
    }
    let previews_before = dispatch.previews.get();
    let error = preview_update(&f, locked.clone()).await.unwrap_err();
    assert_eq!(
        scheduled_error(error.as_ref()).code,
        "SCHEDULED_PROMPT_VALIDATION_FAILED"
    );
    assert_eq!(dispatch.previews.get(), previews_before);
    let error = put_update(&f, locked, "synthetic-digest".into())
        .await
        .unwrap_err();
    assert_eq!(
        scheduled_error(error.as_ref()).code,
        "SCHEDULED_PROMPT_VALIDATION_FAILED"
    );
    assert_eq!(dispatch.previews.get(), previews_before);
    let mut stale = request.clone();
    stale.expected_workflow_revision = 2;
    let error = preview_update(&f, stale).await.unwrap_err();
    assert_eq!(
        scheduled_error(error.as_ref()).code,
        "SCHEDULED_PROMPT_REVISION_CONFLICT"
    );
    assert_eq!(dispatch.previews.get(), previews_before);
    assert_eq!(dispatch.retains.get(), 0);
    assert_eq!(dispatch.active_guards.get(), 0);
    assert_eq!(f.store.revision(), before_revision);
    assert_eq!(f.store.get(&id).unwrap(), before_prompt);
    assert_eq!(f.store.workflow_grant(&id).unwrap(), before_grant);
}

#[tokio::test]
async fn workflow_update_fences_concurrent_firing_plan_movement_revocation_and_cancellation() {
    let f = Fixture::new().await;
    let dispatch = Rc::new(UpdateDispatch::default());
    assert!(f.scheduler.bind_workflow_dispatch(dispatch.clone()));
    let id = enroll(&f, 3).await;
    let before_revision = f.store.revision();
    let request = update_request(&id, before_revision, 3, proposed_at(FIRST, 4, 3));
    let signal = CancellationToken::new();
    let preview = f
        .scheduler
        .preview_workflow_schedule_update(request.clone(), &signal)
        .await
        .unwrap();
    let digest = preview.config_digest;
    dispatch.hold.set(true);
    let update = f.scheduler.update_workflow_schedule_checked(
        update_payload(&request, digest.clone()),
        approver(),
        &signal,
        || Ok(()),
    );
    let movement = async {
        dispatch.entered.notified().await;
        f.time(FIRST);
        (f.cron.at(FIRST).callback)().await;
        dispatch.proceed.notify_one();
    };
    let (result, ()) = tokio::join!(update, movement);
    let error = result.unwrap_err();
    assert_eq!(
        scheduled_error(error.as_ref()).code,
        "SCHEDULED_PROMPT_REVISION_CONFLICT"
    );
    assert_eq!(remaining(&f, &id), 2);
    assert_eq!(next_run_at(&f.store.get(&id).unwrap().schedule), SECOND);
    assert_eq!(f.store.workflow_grant(&id).unwrap().config.revision, 3);
    dispatch.hold.set(false);

    let refreshed = update_request(&id, f.store.revision(), 3, proposed_at(SECOND, 4, 2));
    let refreshed_preview = f
        .scheduler
        .preview_workflow_schedule_update(refreshed.clone(), &signal)
        .await
        .unwrap();
    assert_ne!(refreshed_preview.config_digest, digest);
    let updated = f
        .scheduler
        .update_workflow_schedule_checked(
            update_payload(&refreshed, refreshed_preview.config_digest),
            approver(),
            &signal,
            || Ok(()),
        )
        .await
        .unwrap();
    assert_eq!(remaining(&f, &id), 2);
    let ScheduledPromptTarget::PublishedWorkflow(target) = &updated.scheduled_prompt.target else {
        panic!("updated schedule must keep its published workflow target");
    };
    assert_eq!(target.revision, 4);
    assert_eq!(target.remaining_firings, 2);
    assert_eq!(f.store.workflow_grant(&id).unwrap().config.max_firings, 2);

    let before_revision = f.store.revision();
    let request = update_request(&id, before_revision, 4, proposed_at(SECOND, 5, 2));
    let preview = f
        .scheduler
        .preview_workflow_schedule_update(request.clone(), &signal)
        .await
        .unwrap();
    dispatch.hold.set(true);
    dispatch.plan.set(1);
    let update = f.scheduler.update_workflow_schedule_checked(
        update_payload(&request, preview.config_digest),
        approver(),
        &signal,
        || Ok(()),
    );
    let release = async {
        dispatch.entered.notified().await;
        dispatch.proceed.notify_one();
    };
    let (result, ()) = tokio::join!(update, release);
    let error = result.unwrap_err();
    assert_eq!(
        scheduled_error(error.as_ref()).code,
        "SCHEDULED_PROMPT_VALIDATION_FAILED"
    );
    assert_eq!(f.store.revision(), before_revision);
    dispatch.hold.set(false);
    dispatch.plan.set(0);

    dispatch.revoked.set(true);
    let error = preview_update(&f, request.clone()).await.unwrap_err();
    assert_eq!(
        domain_error(error.as_ref()).code,
        ErrorCode::WORKFLOW_CONFLICT
    );
    let error = put_update(&f, request.clone(), "synthetic-digest".into())
        .await
        .unwrap_err();
    assert_eq!(
        domain_error(error.as_ref()).code,
        ErrorCode::WORKFLOW_CONFLICT
    );
    dispatch.revoked.set(false);

    let preview = f
        .scheduler
        .preview_workflow_schedule_update(request.clone(), &signal)
        .await
        .unwrap();
    dispatch.hold.set(true);
    let update = f.scheduler.update_workflow_schedule_checked(
        update_payload(&request, preview.config_digest),
        approver(),
        &signal,
        || Ok(()),
    );
    let revoke = async {
        dispatch.entered.notified().await;
        dispatch.revoked.set(true);
        dispatch.proceed.notify_one();
    };
    let (result, ()) = tokio::join!(update, revoke);
    let error = result.unwrap_err();
    assert_eq!(
        domain_error(error.as_ref()).code,
        ErrorCode::WORKFLOW_CONFLICT
    );
    assert_eq!(f.store.revision(), before_revision);
    assert_eq!(f.store.workflow_grant(&id).unwrap().config.revision, 4);
    dispatch.hold.set(false);
    dispatch.revoked.set(false);

    let preview = f
        .scheduler
        .preview_workflow_schedule_update(request.clone(), &signal)
        .await
        .unwrap();
    dispatch.hold.set(true);
    let cancel_signal = CancellationToken::new();
    let update = f.scheduler.update_workflow_schedule_checked(
        update_payload(&request, preview.config_digest),
        approver(),
        &cancel_signal,
        || Ok(()),
    );
    let cancel = async {
        dispatch.entered.notified().await;
        cancel_signal.cancel();
        dispatch.proceed.notify_one();
    };
    let (result, ()) = tokio::join!(update, cancel);
    let error = result.unwrap_err();
    assert_eq!(
        scheduled_error(error.as_ref()).code,
        "SCHEDULED_PROMPT_VALIDATION_FAILED"
    );
    assert_eq!(f.store.revision(), before_revision);
    assert_eq!(f.store.workflow_grant(&id).unwrap().config.revision, 4);
}

#[tokio::test]
async fn workflow_update_refreshes_authorized_references_and_requires_review_for_target_changes() {
    let f = Fixture::new().await;
    let dispatch = Rc::new(UpdateDispatch::default());
    assert!(f.scheduler.bind_workflow_dispatch(dispatch.clone()));
    let id = enroll(&f, 3).await;
    assert!(f.store.references_workflow_executor(REMOTE));
    assert!(f.store.references_api_provider(PROVIDER));
    assert!(!f.store.references_workflow_executor("local"));
    assert!(!f.store.references_api_provider("synthetic-provider-next"));
    let mut proposed = proposed_at(FIRST, 4, 3);
    proposed.target.executor_id = "local".into();
    proposed.target.project_path = "/synthetic/moved".into();
    proposed.budget = WorkflowBudget { max_launches: 2 };
    *dispatch.action_executor.borrow_mut() = "synthetic-executor-next".into();
    *dispatch.provider.borrow_mut() = "synthetic-provider-next".into();
    let request = update_request(&id, f.store.revision(), 3, proposed);
    let preview = preview_update(&f, request.clone()).await.unwrap();
    let updated = put_update(&f, request, preview.config_digest)
        .await
        .unwrap();
    let grant = f.store.workflow_grant(&id).unwrap();
    assert!(grant.executors.contains("local"));
    assert!(grant.executors.contains("synthetic-executor-next"));
    assert!(!grant.executors.contains(REMOTE));
    assert_eq!(grant.providers.len(), 1);
    assert!(grant.providers.contains("synthetic-provider-next"));
    assert!(!f.store.references_workflow_executor(REMOTE));
    assert!(!f.store.references_api_provider(PROVIDER));
    assert!(f.store.references_workflow_executor("local"));
    assert!(
        f.store
            .references_workflow_executor("synthetic-executor-next")
    );
    assert!(f.store.references_api_provider("synthetic-provider-next"));
    let ScheduledPromptTarget::PublishedWorkflow(target) = &updated.scheduled_prompt.target else {
        panic!("updated schedule must keep its published workflow target");
    };
    assert_eq!(target.target.executor_id, "local");
    assert_eq!(target.target.project_path, "/synthetic/moved");
    assert_eq!(target.budget.max_launches, 2);
}

#[tokio::test]
async fn workflow_update_preserves_identity_quota_and_receipts_across_restart_and_firing() {
    let f = Fixture::new().await;
    let dispatch: Rc<WorkflowDispatch> = bind(&f);
    let mut original = config(3);
    original.name = Some("Synthetic workflow schedule".into());
    original.target.project_path = "/synthetic/original".into();
    let created = enroll_config(&f, original.clone()).await.unwrap();
    let id = created.scheduled_prompt.id;
    let before = f.store.get(&id).unwrap();
    assert_eq!(before.name.as_deref(), Some("Synthetic workflow schedule"));
    f.time(FIRST);
    (f.cron.at(FIRST).callback)().await;
    assert_eq!(remaining(&f, &id), 2);
    assert_eq!(next_run_at(&f.store.get(&id).unwrap().schedule), SECOND);
    assert_eq!(dispatch.calls.borrow().len(), 1);
    assert_eq!(dispatch.calls.borrow()[0].0.config.revision, 3);
    let stored_before_update = f.store.get(&id).unwrap();
    let run_log_before = f.scheduler.snapshot().run_log;
    assert_eq!(run_log_before.len(), 1);
    let old_job = f.cron.at(SECOND);
    let mut proposed = proposed_at(SECOND, 4, 2);
    proposed.name = Some("Synthetic workflow schedule".into());
    proposed.inputs.insert("key".into(), json!("updated"));
    proposed.budget = WorkflowBudget { max_launches: 2 };
    proposed.target.project_path = "/synthetic/updated".into();
    let expected_revision = f.store.revision();
    for max_firings in [3, 1] {
        let error = preview_update(
            &f,
            update_request(
                &id,
                expected_revision,
                3,
                proposed_at(SECOND, 4, max_firings),
            ),
        )
        .await
        .unwrap_err();
        assert_eq!(
            scheduled_error(error.as_ref()).code,
            "SCHEDULED_PROMPT_VALIDATION_FAILED"
        );
        assert_eq!(scheduled_error(error.as_ref()).status, 400);
    }
    let request = update_request(&id, expected_revision, 3, proposed.clone());
    let preview = preview_update(&f, request.clone()).await.unwrap();
    let updated = put_update(&f, request, preview.config_digest)
        .await
        .unwrap();
    let prompt = updated.scheduled_prompt;
    assert_eq!(prompt.id, id);
    assert_eq!(prompt.created_at, before.created_at);
    assert_eq!(prompt.updated_at, FIRST);
    assert_eq!(prompt.name, stored_before_update.name);
    assert_eq!(prompt.prompt, stored_before_update.prompt);
    assert_eq!(prompt.schedule, stored_before_update.schedule);
    assert!(prompt.enabled);
    let ScheduledPromptTarget::PublishedWorkflow(target) = &prompt.target else {
        panic!("updated schedule must keep its published workflow target");
    };
    assert_eq!(target.definition_id, "synthetic-workflow");
    assert_eq!(target.revision, 4);
    assert_eq!(target.inputs.get("key"), Some(&json!("updated")));
    assert_eq!(target.budget.max_launches, 2);
    assert_eq!(target.target.project_path, "/synthetic/updated");
    assert_eq!(target.remaining_firings, 2);
    let grant = f.store.workflow_grant(&id).unwrap();
    assert_eq!(grant.config.revision, 4);
    assert_eq!(grant.config.max_firings, 2);
    assert_eq!(grant.config.inputs.get("key"), Some(&json!("updated")));
    assert_eq!(grant.config.budget.max_launches, 2);
    assert_eq!(grant.config.target.project_path, "/synthetic/updated");
    assert_eq!(grant.plan_digest, "synthetic-plan-0");
    assert!(grant.matches(&prompt));
    assert_eq!(f.scheduler.snapshot().run_log, run_log_before);
    assert!(old_job.stopped.get());
    let new_job = f.cron.at(SECOND);
    assert!(!new_job.stopped.get());
    assert!(!Rc::ptr_eq(&old_job, &new_job));

    f.scheduler.stop();
    let Fixture {
        workspace, clock, ..
    } = f;
    let store = Rc::new(ScheduledPromptStore::new(
        workspace.path().to_str().unwrap(),
        ScheduledPromptStoreOptions::default(),
        clock.clone(),
    ));
    let restarted = Fixture::with_store(workspace, store, clock);
    let restarted_dispatch: Rc<WorkflowDispatch> = bind(&restarted);
    restarted
        .scheduler
        .start(restarted.clock.now_ms())
        .await
        .unwrap();
    assert_eq!(restarted.store.get(&id).unwrap(), prompt);
    assert_eq!(restarted.store.workflow_grant(&id).unwrap(), grant);
    assert_eq!(prompt_jobs(&restarted), 1);
    assert!(!restarted.cron.at(SECOND).stopped.get());
    restarted.time(SECOND);
    (restarted.cron.at(SECOND).callback)().await;
    assert_eq!(remaining(&restarted, &id), 1);
    assert_eq!(
        next_run_at(&restarted.store.get(&id).unwrap().schedule),
        THIRD
    );
    assert_eq!(restarted_dispatch.calls.borrow().len(), 1);
    {
        let calls = restarted_dispatch.calls.borrow();
        let called = &calls[0].0;
        assert_eq!(called.config.revision, 4);
        assert_eq!(called.config.max_firings, 2);
        assert_eq!(called.config.inputs.get("key"), Some(&json!("updated")));
        assert_eq!(called.config.budget.max_launches, 2);
        assert_eq!(called.config.target.project_path, "/synthetic/updated");
        assert_eq!(called.pending_slot.as_deref(), Some(SECOND));
    }
    restarted.time(THIRD);
    (restarted.cron.at(THIRD).callback)().await;
    assert_eq!(remaining(&restarted, &id), 0);
    assert!(!restarted.store.get(&id).unwrap().enabled);
}

#[tokio::test]
async fn workflow_update_reports_partial_writes_and_unknown_outcomes_by_schedule_id() {
    let now = date_parse("2030-01-01T08:00:00.000Z").unwrap();
    let writer = Rc::new(FaultingWriter::default());
    let (f, _) = uncertain_fixture(now, writer.clone());
    f.scheduler.start(now).await.unwrap();
    let _dispatch: Rc<WorkflowDispatch> = bind(&f);
    let id = enroll(&f, 3).await;
    let before_revision = f.store.revision();
    let before_prompt = f.store.get(&id).unwrap();
    let before_grant = f.store.workflow_grant(&id).unwrap();
    let initial_job = f.cron.at(FIRST);
    let mut proposed = proposed_at(FIRST, 4, 3);
    proposed.inputs.insert("key".into(), json!("updated"));
    let request = update_request(&id, before_revision, 3, proposed);
    let signal = CancellationToken::new();
    let preview = f
        .scheduler
        .preview_workflow_schedule_update(request.clone(), &signal)
        .await
        .unwrap();
    let digest = preview.config_digest;

    writer.0.set(Some(WriteFault::BeforeRenameAfter(0)));
    let error = f
        .scheduler
        .update_workflow_schedule_checked(
            update_payload(&request, digest.clone()),
            approver(),
            &signal,
            || Ok(()),
        )
        .await
        .unwrap_err();
    assert!(
        error
            .downcast_ref::<ScheduledPromptWriteError>()
            .is_some_and(|failure| !failure.renamed)
    );
    assert_eq!(f.store.revision(), before_revision);
    assert_eq!(f.store.get(&id).unwrap(), before_prompt);
    assert_eq!(f.store.workflow_grant(&id).unwrap(), before_grant);
    assert!(!initial_job.stopped.get());
    assert_eq!(f.invalidations.borrow().len(), 1);

    writer.0.set(Some(WriteFault::AfterRename));
    let error = f
        .scheduler
        .update_workflow_schedule_checked(
            update_payload(&request, digest.clone()),
            approver(),
            &signal,
            || Ok(()),
        )
        .await
        .unwrap_err();
    let unknown = error
        .downcast::<ScheduledPromptUpdateOutcomeUnknownError>()
        .unwrap();
    assert_eq!(unknown.schedule_id, id);
    assert_eq!(
        unknown.to_string(),
        "Scheduled prompt update outcome is unknown"
    );
    assert_eq!(f.store.revision(), before_revision);
    assert_eq!(f.store.get(&id).unwrap(), before_prompt);
    assert_eq!(f.store.workflow_grant(&id).unwrap(), before_grant);
    assert!(!initial_job.stopped.get());
    assert_eq!(f.invalidations.borrow().len(), 1);
    let file = std::fs::read_to_string(f.workspace.path().join("scheduled-prompts.json")).unwrap();
    let stored: Value = garcon_js::json::from_str(&file).unwrap();
    assert_eq!(stored["revision"].as_u64(), Some(2));
    assert_eq!(stored["prompts"][0]["id"].as_str(), Some(id.as_str()));
    assert_eq!(stored["prompts"][0]["target"]["revision"].as_u64(), Some(4));
    assert_eq!(
        stored["prompts"][0]["target"]["remainingFirings"].as_u64(),
        Some(3)
    );
    assert_eq!(
        stored["workflowGrants"][id.as_str()]["config"]["revision"].as_u64(),
        Some(4)
    );
    assert_eq!(
        stored["workflowGrants"][id.as_str()]["config"]["maxFirings"].as_u64(),
        Some(3)
    );

    writer.0.set(None);
    let error = f
        .scheduler
        .update_workflow_schedule_checked(
            update_payload(&request, digest),
            approver(),
            &signal,
            || Ok(()),
        )
        .await
        .unwrap_err();
    assert_eq!(
        scheduled_error(error.as_ref()).code,
        "SCHEDULED_PROMPT_STORAGE_UNAVAILABLE"
    );
    assert_eq!(scheduled_error(error.as_ref()).status, 503);
    assert_eq!(f.store.revision(), before_revision);
    let file = std::fs::read_to_string(f.workspace.path().join("scheduled-prompts.json")).unwrap();
    let stored: Value = garcon_js::json::from_str(&file).unwrap();
    assert_eq!(stored["revision"].as_u64(), Some(2));
    assert_eq!(stored["prompts"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn workflow_update_rejects_a_proposed_save_superseded_by_a_newer_head() {
    let f = Fixture::new().await;
    let dispatch = Rc::new(UpdateDispatch::default());
    assert!(f.scheduler.bind_workflow_dispatch(dispatch.clone()));
    let id = enroll(&f, 3).await;
    let before_revision = f.store.revision();
    let before_prompt = f.store.get(&id).unwrap();
    let before_grant = f.store.workflow_grant(&id).unwrap();
    dispatch.head_revision.set(Some(4));
    let request = update_request(&id, before_revision, 3, proposed_at(FIRST, 4, 3));
    let preview = preview_update(&f, request.clone()).await.unwrap();
    assert_eq!(dispatch.retains.get(), 1);
    assert_eq!(dispatch.active_guards.get(), 0);
    dispatch.head_revision.set(Some(5));
    let error = f
        .scheduler
        .update_workflow_schedule_checked(
            update_payload(&request, preview.config_digest),
            approver(),
            &CancellationToken::new(),
            || Ok(()),
        )
        .await
        .unwrap_err();
    let error = domain_error(error.as_ref());
    assert_eq!(error.code, ErrorCode::WORKFLOW_CONFLICT);
    assert_eq!(error.status, 409);
    assert_eq!(dispatch.retains.get(), 2);
    assert_eq!(dispatch.active_guards.get(), 0);
    assert_eq!(f.store.revision(), before_revision);
    assert_eq!(f.store.get(&id).unwrap(), before_prompt);
    assert_eq!(f.store.workflow_grant(&id).unwrap(), before_grant);
    let error = preview_update(&f, request).await.unwrap_err();
    let error = domain_error(error.as_ref());
    assert_eq!(error.code, ErrorCode::WORKFLOW_CONFLICT);
    assert_eq!(error.status, 409);
    let request_c = update_request(&id, before_revision, 3, proposed_at(FIRST, 5, 3));
    let preview_c = preview_update(&f, request_c.clone()).await.unwrap();
    let updated = put_update(&f, request_c, preview_c.config_digest)
        .await
        .unwrap();
    let ScheduledPromptTarget::PublishedWorkflow(target) = &updated.scheduled_prompt.target else {
        panic!("updated schedule must keep its published workflow target");
    };
    assert_eq!(target.revision, 5);
    assert_eq!(dispatch.active_guards.get(), 0);
    assert_eq!(f.store.revision(), before_revision + 1);
}

#[tokio::test]
async fn workflow_update_rejects_a_save_superseded_while_awaiting_preview() {
    let f = Fixture::new().await;
    let dispatch = Rc::new(UpdateDispatch::default());
    assert!(f.scheduler.bind_workflow_dispatch(dispatch.clone()));
    let id = enroll(&f, 3).await;
    let before_revision = f.store.revision();
    let before_prompt = f.store.get(&id).unwrap();
    let before_grant = f.store.workflow_grant(&id).unwrap();
    dispatch.head_revision.set(Some(4));
    let request = update_request(&id, before_revision, 3, proposed_at(FIRST, 4, 3));
    let signal = CancellationToken::new();
    dispatch.hold.set(true);
    let preview = f
        .scheduler
        .preview_workflow_schedule_update(request.clone(), &signal);
    let publish_c = async {
        dispatch.entered.notified().await;
        dispatch.head_revision.set(Some(5));
        dispatch.proceed.notify_one();
    };
    let (result, ()) = tokio::join!(preview, publish_c);
    let error = result.unwrap_err();
    let error = domain_error(error.as_ref());
    assert_eq!(error.code, ErrorCode::WORKFLOW_CONFLICT);
    assert_eq!(error.status, 409);
    assert_eq!(dispatch.active_guards.get(), 0);
    dispatch.hold.set(false);
    dispatch.head_revision.set(Some(4));
    let preview = preview_update(&f, request.clone()).await.unwrap();
    dispatch.hold.set(true);
    let update = f.scheduler.update_workflow_schedule_checked(
        update_payload(&request, preview.config_digest),
        approver(),
        &signal,
        || Ok(()),
    );
    let publish_c = async {
        dispatch.entered.notified().await;
        dispatch.head_revision.set(Some(5));
        dispatch.proceed.notify_one();
    };
    let (result, ()) = tokio::join!(update, publish_c);
    let error = result.unwrap_err();
    let error = domain_error(error.as_ref());
    assert_eq!(error.code, ErrorCode::WORKFLOW_CONFLICT);
    assert_eq!(error.status, 409);
    assert_eq!(dispatch.active_guards.get(), 0);
    dispatch.hold.set(false);
    assert_eq!(f.store.revision(), before_revision);
    assert_eq!(f.store.get(&id).unwrap(), before_prompt);
    assert_eq!(f.store.workflow_grant(&id).unwrap(), before_grant);
}

#[tokio::test]
async fn workflow_update_rejects_a_save_superseded_while_awaiting_the_head_guard() {
    let f = Fixture::new().await;
    let dispatch = Rc::new(UpdateDispatch::default());
    assert!(f.scheduler.bind_workflow_dispatch(dispatch.clone()));
    let id = enroll(&f, 3).await;
    let before_revision = f.store.revision();
    let before_prompt = f.store.get(&id).unwrap();
    let before_grant = f.store.workflow_grant(&id).unwrap();
    dispatch.head_revision.set(Some(4));
    let request = update_request(&id, before_revision, 3, proposed_at(FIRST, 4, 3));
    let signal = CancellationToken::new();
    dispatch.retain_hold.set(true);
    let preview = f
        .scheduler
        .preview_workflow_schedule_update(request.clone(), &signal);
    let publish_c = async {
        dispatch.retain_entered.notified().await;
        dispatch.head_revision.set(Some(5));
        dispatch.retain_proceed.notify_one();
    };
    let (result, ()) = tokio::join!(preview, publish_c);
    let error = result.unwrap_err();
    let error = domain_error(error.as_ref());
    assert_eq!(error.code, ErrorCode::WORKFLOW_CONFLICT);
    assert_eq!(error.status, 409);
    assert_eq!(dispatch.active_guards.get(), 0);
    dispatch.retain_hold.set(false);
    dispatch.head_revision.set(Some(4));
    let preview = preview_update(&f, request.clone()).await.unwrap();
    dispatch.retain_hold.set(true);
    let update = f.scheduler.update_workflow_schedule_checked(
        update_payload(&request, preview.config_digest),
        approver(),
        &signal,
        || Ok(()),
    );
    let publish_c = async {
        dispatch.retain_entered.notified().await;
        dispatch.head_revision.set(Some(5));
        dispatch.retain_proceed.notify_one();
    };
    let (result, ()) = tokio::join!(update, publish_c);
    let error = result.unwrap_err();
    let error = domain_error(error.as_ref());
    assert_eq!(error.code, ErrorCode::WORKFLOW_CONFLICT);
    assert_eq!(error.status, 409);
    assert_eq!(dispatch.active_guards.get(), 0);
    dispatch.retain_hold.set(false);
    assert_eq!(f.store.revision(), before_revision);
    assert_eq!(f.store.get(&id).unwrap(), before_prompt);
    assert_eq!(f.store.workflow_grant(&id).unwrap(), before_grant);
}

#[tokio::test]
async fn workflow_update_holds_the_head_guard_through_the_durable_mutation() {
    let f = Fixture::new().await;
    let dispatch = Rc::new(UpdateDispatch::default());
    assert!(f.scheduler.bind_workflow_dispatch(dispatch.clone()));
    let id = enroll(&f, 3).await;
    dispatch.head_revision.set(Some(4));
    let request = update_request(&id, f.store.revision(), 3, proposed_at(FIRST, 4, 3));
    let preview = preview_update(&f, request.clone()).await.unwrap();
    assert_eq!(dispatch.active_guards.get(), 0);
    let active = dispatch.active_guards.clone();
    let updated = f
        .scheduler
        .update_workflow_schedule_checked(
            update_payload(&request, preview.config_digest),
            approver(),
            &CancellationToken::new(),
            || {
                assert_eq!(active.get(), 1);
                Ok(())
            },
        )
        .await
        .unwrap();
    assert_eq!(dispatch.active_guards.get(), 0);
    assert_eq!(dispatch.retains.get(), 2);
    let ScheduledPromptTarget::PublishedWorkflow(target) = &updated.scheduled_prompt.target else {
        panic!("updated schedule must keep its published workflow target");
    };
    assert_eq!(target.revision, 4);
}

#[tokio::test]
async fn workflow_update_preview_rechecks_expected_versions_after_the_head_guard_awaits() {
    let f = Fixture::new().await;
    let dispatch = Rc::new(UpdateDispatch::default());
    assert!(f.scheduler.bind_workflow_dispatch(dispatch.clone()));
    let id = enroll(&f, 3).await;
    let before_prompt = f.store.get(&id).unwrap();
    let before_grant = f.store.workflow_grant(&id).unwrap();
    dispatch.head_revision.set(Some(4));
    let request = update_request(&id, f.store.revision(), 3, proposed_at(FIRST, 4, 3));
    let signal = CancellationToken::new();
    dispatch.retain_hold.set(true);
    let preview = f
        .scheduler
        .preview_workflow_schedule_update(request, &signal);
    let move_schedule = async {
        dispatch.retain_entered.notified().await;
        f.scheduler
            .create(f.store.revision(), &definition(SECOND))
            .await
            .unwrap();
        dispatch.retain_proceed.notify_one();
    };
    let (result, ()) = tokio::join!(preview, move_schedule);
    let error = result.unwrap_err();
    let error = scheduled_error(error.as_ref());
    assert_eq!(error.code, "SCHEDULED_PROMPT_REVISION_CONFLICT");
    assert_eq!(error.status, 409);
    assert!(error.retryable);
    assert_eq!(dispatch.active_guards.get(), 0);
    assert_eq!(f.store.revision(), 2);
    assert_eq!(f.store.get(&id).unwrap(), before_prompt);
    assert_eq!(f.store.workflow_grant(&id).unwrap(), before_grant);
}

#[tokio::test]
async fn workflow_update_fences_cancellation_and_revocation_while_awaiting_the_head_guard() {
    let f = Fixture::new().await;
    let dispatch = Rc::new(UpdateDispatch::default());
    assert!(f.scheduler.bind_workflow_dispatch(dispatch.clone()));
    let id = enroll(&f, 3).await;
    dispatch.head_revision.set(Some(4));
    let before_revision = f.store.revision();
    let before_prompt = f.store.get(&id).unwrap();
    let before_grant = f.store.workflow_grant(&id).unwrap();
    let request = update_request(&id, before_revision, 3, proposed_at(FIRST, 4, 3));
    let preview = preview_update(&f, request.clone()).await.unwrap();
    let signal = CancellationToken::new();
    dispatch.retain_hold.set(true);
    let update = f.scheduler.update_workflow_schedule_checked(
        update_payload(&request, preview.config_digest.clone()),
        approver(),
        &signal,
        || Ok(()),
    );
    let cancel = async {
        dispatch.retain_entered.notified().await;
        signal.cancel();
        dispatch.retain_proceed.notify_one();
    };
    let (result, ()) = tokio::join!(update, cancel);
    let error = result.unwrap_err();
    assert_eq!(
        scheduled_error(error.as_ref()).code,
        "SCHEDULED_PROMPT_VALIDATION_FAILED"
    );
    assert_eq!(dispatch.active_guards.get(), 0);
    assert_eq!(f.store.revision(), before_revision);
    assert_eq!(f.store.get(&id).unwrap(), before_prompt);
    assert_eq!(f.store.workflow_grant(&id).unwrap(), before_grant);
    dispatch.retain_hold.set(false);

    let signal = CancellationToken::new();
    dispatch.retain_hold.set(true);
    let update = f.scheduler.update_workflow_schedule_checked(
        update_payload(&request, preview.config_digest),
        approver(),
        &signal,
        || Ok(()),
    );
    let revoke = async {
        dispatch.retain_entered.notified().await;
        dispatch.revoked.set(true);
        dispatch.retain_proceed.notify_one();
    };
    let (result, ()) = tokio::join!(update, revoke);
    let error = result.unwrap_err();
    let error = domain_error(error.as_ref());
    assert_eq!(error.code, ErrorCode::WORKFLOW_CONFLICT);
    assert_eq!(error.status, 409);
    assert_eq!(dispatch.active_guards.get(), 0);
    dispatch.retain_hold.set(false);
    dispatch.revoked.set(false);
    assert_eq!(f.store.revision(), before_revision);
    assert_eq!(f.store.get(&id).unwrap(), before_prompt);
    assert_eq!(f.store.workflow_grant(&id).unwrap(), before_grant);
}

#[tokio::test]
async fn workflow_update_head_guard_does_not_revalidate_creation_or_pinned_firings() {
    let f = Fixture::new().await;
    let dispatch = Rc::new(UpdateDispatch::default());
    assert!(f.scheduler.bind_workflow_dispatch(dispatch.clone()));
    dispatch.head_revision.set(Some(5));
    let id = enroll_config(&f, config(3))
        .await
        .unwrap()
        .scheduled_prompt
        .id;
    assert_eq!(dispatch.retains.get(), 0);
    let grant_before = f.store.workflow_grant(&id).unwrap();
    assert_eq!(grant_before.config.revision, 3);
    f.time(FIRST);
    (f.cron.at(FIRST).callback)().await;
    assert_eq!(dispatch.retains.get(), 0);
    assert_eq!(dispatch.active_guards.get(), 0);
    assert_eq!(remaining(&f, &id), 2);
    let grant_after = f.store.workflow_grant(&id).unwrap();
    assert_eq!(grant_after.config, grant_before.config);
    assert_eq!(grant_after.config_digest, grant_before.config_digest);
    assert_eq!(grant_after.plan_digest, grant_before.plan_digest);
    assert!(grant_after.pending_slot.is_none());
    let ScheduledPromptTarget::PublishedWorkflow(target) = &f.store.get(&id).unwrap().target else {
        panic!("pinned schedule must keep its published workflow target");
    };
    assert_eq!(target.revision, 3);
    assert_eq!(target.remaining_firings, 2);
    assert_eq!(
        f.scheduler.snapshot().run_log.last().unwrap().outcome,
        ScheduledPromptRunOutcome::StartedWorkflow
    );
}

#[tokio::test]
async fn workflow_update_reports_unknown_outcome_and_invalidates_when_timer_registration_fails() {
    let f = Fixture::new().await;
    let _dispatch: Rc<WorkflowDispatch> = bind(&f);
    let id = enroll(&f, 3).await;
    let before_prompt = f.store.get(&id).unwrap();
    let before_grant = f.store.workflow_grant(&id).unwrap();
    let initial_job = f.cron.at(FIRST);
    let mut proposed = proposed_at(FIRST, 4, 3);
    proposed.inputs.insert("key".into(), json!("updated"));
    let request = update_request(&id, f.store.revision(), 3, proposed);
    let preview = preview_update(&f, request.clone()).await.unwrap();
    f.cron.fail.set(true);
    let error = put_update(&f, request, preview.config_digest)
        .await
        .unwrap_err();
    let unknown = error
        .downcast::<ScheduledPromptUpdateOutcomeUnknownError>()
        .unwrap();
    assert_eq!(unknown.schedule_id, id);
    assert_eq!(
        unknown.to_string(),
        "Scheduled prompt update outcome is unknown"
    );
    assert!(initial_job.stopped.get());
    assert_eq!(prompt_jobs(&f), 1);
    assert!(all_prompt_jobs_stopped(&f));
    assert_eq!(f.invalidations.borrow().len(), 2);
    assert_eq!(
        f.invalidations.borrow().last(),
        Some(&ScheduledPromptsInvalidationReason::Updated)
    );
    let stored = f.store.get(&id).unwrap();
    assert_ne!(stored, before_prompt);
    assert!(stored.enabled);
    assert_eq!(stored.created_at, before_prompt.created_at);
    let ScheduledPromptTarget::PublishedWorkflow(target) = &stored.target else {
        panic!("updated schedule must keep its published workflow target");
    };
    assert_eq!(target.revision, 4);
    assert_eq!(target.inputs.get("key"), Some(&json!("updated")));
    let grant = f.store.workflow_grant(&id).unwrap();
    assert_ne!(grant.config, before_grant.config);
    assert_eq!(grant.config.revision, 4);
    assert_eq!(grant.config.inputs.get("key"), Some(&json!("updated")));
    assert!(grant.matches(&stored));
    assert_eq!(f.store.revision(), 2);
}

#[tokio::test]
async fn scheduled_route_is_bound_to_the_approved_executor_at_dispatch() {
    let f = Fixture::new().await;
    let dispatch = bind(&f);
    let mut proposed = config(2);
    proposed.target.model_spec = Some(
        serde_json::from_value(json!({
            "kind":"model","executorId":REMOTE,"agentId":"synthetic","model":"chosen",
            "apiProviderId":PROVIDER,"modelEndpointId":"endpoint-a","thinkingMode":"high"
        }))
        .unwrap(),
    );
    proposed.target.project_spec = Some(
        serde_json::from_value(json!({
            "kind":"project","executorId":REMOTE,"projectPath":"/synthetic"
        }))
        .unwrap(),
    );
    let mut conflicting = proposed.clone();
    conflicting.target.model_spec.as_mut().unwrap().executor_id = "local".into();
    assert!(enroll_config(&f, conflicting).await.is_err());
    for candidate in [config(2), proposed.clone()] {
        let mut wire = json!(candidate);
        wire["target"]["modelSelection"] = json!({
            "model":"review-model","apiProviderId":"p","modelEndpointId":"e","thinkingMode":"high"
        });
        let error = serde_json::from_value::<WorkflowScheduleConfig>(wire).unwrap_err();
        assert!(error.to_string().contains("unknown field `modelSelection`"));
    }
    enroll_config(&f, proposed.clone()).await.unwrap();
    f.time(FIRST);
    (f.cron.at(FIRST).callback)().await;
    let calls = dispatch.calls.borrow();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0.config.target, proposed.target);
}
