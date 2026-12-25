use std::{
    cell::{OnceCell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
};

use async_trait::async_trait;
use garcon_base::{log::Logger, reference_retention::ReferenceLease};
use garcon_contract::{
    scheduled_prompts::{
        CreateWorkflowScheduleRequest, MAX_WORKFLOW_SCHEDULE_FIRINGS,
        MAX_WORKFLOW_SCHEDULE_INPUT_BYTES, PreviewWorkflowScheduleUpdateRequest,
        PublishedWorkflowScheduledPromptTarget, ScheduledPrompt, ScheduledPromptDefinitionInput,
        ScheduledPromptSchedule, ScheduledPromptScheduleInput, ScheduledPromptTarget,
        ScheduledPromptsInvalidationReason, UpdateWorkflowScheduleRequest, WorkflowScheduleConfig,
        WorkflowSchedulePreviewResponse, is_minute_aligned_iso,
        is_scheduled_prompt_interval_minutes, normalize_scheduled_prompt_name,
    },
    workflows::{WorkflowPreviewResponse, workflow_json_digest},
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::clock::{parse_iso_timestamp, to_iso_string};
use garcon_stores::scheduled_prompts::store::{
    ScheduledPromptDomainError, ScheduledPromptStore, ScheduledPromptWriteError,
    WorkflowScheduleGrant,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    ScheduledPromptCreationResult, ScheduledPromptScheduler, create_logger, next_minute,
    prompt_from_definition, prompt_not_found, validation_error,
};

pub struct WorkflowScheduleApprover {
    pub actor: String,
    pub username: Option<String>,
    pub credential_revision: Option<u64>,
}

#[derive(Debug, thiserror::Error)]
#[error("Scheduled prompt update outcome is unknown")]
pub struct ScheduledPromptUpdateOutcomeUnknownError {
    pub schedule_id: String,
    #[source]
    cause: Box<dyn std::error::Error>,
}

#[async_trait(?Send)]
pub trait ScheduledWorkflowDispatch {
    fn assert_approver(&self, actor: &str, credential_revision: Option<u64>) -> ExecutorResult<()>;

    async fn missing_workflows(&self, definition_ids: Vec<String>) -> ExecutorResult<Vec<String>>;

    async fn preview(
        &self,
        config: &WorkflowScheduleConfig,
        signal: &CancellationToken,
    ) -> ExecutorResult<WorkflowPreviewResponse>;

    async fn retain_pinned_revision(
        &self,
        config: &WorkflowScheduleConfig,
        signal: &CancellationToken,
    ) -> ExecutorResult<ReferenceLease>;

    async fn retain_update_head(
        &self,
        config: &WorkflowScheduleConfig,
        signal: &CancellationToken,
    ) -> ExecutorResult<ReferenceLease>;

    async fn start(
        &self,
        grant: WorkflowScheduleGrant,
        schedule_id: String,
        slot_utc: String,
        signal: &CancellationToken,
    ) -> ExecutorResult<String>;

    async fn close_interrupted(
        &self,
        grant: &WorkflowScheduleGrant,
        id: &str,
        slot: &str,
    ) -> ExecutorResult<Option<String>>;
}

#[derive(Default)]
pub(super) struct Workflows {
    dispatch: OnceCell<Rc<dyn ScheduledWorkflowDispatch>>,
    admitting: RefCell<HashMap<String, CancellationToken>>,
}

pub(super) struct Admission<'a> {
    workflows: &'a Workflows,
    id: &'a str,
    pub(super) signal: CancellationToken,
    _executors: Option<ReferenceLease>,
    _providers: Option<ReferenceLease>,
}

impl Drop for Admission<'_> {
    fn drop(&mut self) {
        self.workflows.admitting.borrow_mut().remove(self.id);
    }
}

impl Workflows {
    pub(super) fn assert_approver_for(
        &self,
        actor: &str,
        credential_revision: Option<u64>,
    ) -> ExecutorResult<()> {
        self.dispatch()?.assert_approver(actor, credential_revision)
    }

    pub(super) fn assert_approver(&self, grant: &WorkflowScheduleGrant) -> ExecutorResult<()> {
        self.assert_approver_for(&grant.actor, grant.credential_revision)
    }

    pub(super) async fn retain_update_head(
        &self,
        config: &WorkflowScheduleConfig,
        signal: &CancellationToken,
    ) -> ExecutorResult<ReferenceLease> {
        self.dispatch()?.retain_update_head(config, signal).await
    }

    pub(super) async fn close_interrupted(
        &self,
        grant: &WorkflowScheduleGrant,
        id: &str,
        slot: &str,
    ) -> ExecutorResult<Option<String>> {
        self.dispatch()?.close_interrupted(grant, id, slot).await
    }

    fn dispatch(&self) -> ExecutorResult<&dyn ScheduledWorkflowDispatch> {
        self.dispatch
            .get()
            .map(Rc::as_ref)
            .ok_or_else(|| validation_error("The workflow run service is unavailable.").into())
    }

    pub(super) fn cancel(&self, id: &str) {
        if let Some(token) = self.admitting.borrow().get(id) {
            token.cancel();
        }
    }

    pub(super) async fn missing_workflows(
        &self,
        definition_ids: Vec<String>,
    ) -> ExecutorResult<Vec<String>> {
        match self.dispatch.get() {
            Some(dispatch) => dispatch.missing_workflows(definition_ids).await,
            None => Ok(Vec::new()),
        }
    }

    pub(super) fn cancel_all(&self) {
        for token in self.admitting.borrow().values() {
            token.cancel();
        }
    }

    pub(super) async fn revalidate(
        &self,
        grant: &WorkflowScheduleGrant,
        signal: &CancellationToken,
    ) -> ExecutorResult<ReferenceLease> {
        validate_schedule_target(&grant.config)?;
        self.assert_approver(grant)?;
        let preview = self.dispatch()?.preview(&grant.config, signal).await?;
        if preview.preview_digest != grant.plan_digest {
            return Err(validation_error(
                "The approved workflow launch plan changed. Preview a new schedule.",
            )
            .into());
        }
        self.dispatch()?
            .retain_pinned_revision(&grant.config, signal)
            .await
    }

    pub(super) fn begin<'a>(
        &'a self,
        store: &ScheduledPromptStore,
        grant: &WorkflowScheduleGrant,
        id: &'a str,
    ) -> ExecutorResult<Admission<'a>> {
        self.dispatch()?;
        let executors: Vec<_> = grant.executors.iter().cloned().collect();
        let providers: Vec<_> = grant.providers.iter().cloned().collect();
        let _executors = store.retain_executors(&executors, &executors)?;
        let _providers = store.retain_providers(&providers, &providers)?;
        let mut admitting = self.admitting.borrow_mut();
        if admitting.contains_key(id) {
            return Err(validation_error("The preceding workflow start is still settling.").into());
        }
        let signal = CancellationToken::new();
        admitting.insert(id.to_owned(), signal.clone());
        Ok(Admission {
            workflows: self,
            id,
            signal,
            _executors,
            _providers,
        })
    }

    pub(super) async fn start(
        &self,
        grant: WorkflowScheduleGrant,
        id: &str,
        slot: &str,
        signal: &CancellationToken,
    ) -> ExecutorResult<String> {
        validate_schedule_target(&grant.config)?;
        self.assert_approver(&grant)?;
        self.dispatch()?
            .start(grant, id.to_owned(), slot.to_owned(), signal)
            .await
    }
}

struct WorkflowScheduleUpdateTarget {
    prompt: ScheduledPrompt,
    grant: WorkflowScheduleGrant,
    config: WorkflowScheduleConfig,
}

impl ScheduledPromptScheduler {
    pub(super) async fn pause_missing_workflows(&self) -> ExecutorResult<()> {
        let mut definition_ids: Vec<String> = self
            .deps
            .store
            .list()
            .into_iter()
            .filter(|prompt| prompt.enabled)
            .filter_map(|prompt| match prompt.target {
                ScheduledPromptTarget::PublishedWorkflow(target) => Some(target.definition_id),
                _ => None,
            })
            .collect();
        definition_ids.sort_unstable();
        definition_ids.dedup();
        if definition_ids.is_empty() {
            return Ok(());
        }
        let missing: HashSet<String> = match self.workflows.missing_workflows(definition_ids).await
        {
            Ok(missing) => missing.into_iter().collect(),
            Err(error) => {
                create_logger("scheduled-prompts").warn(&format!(
                        "Could not tell which workflows still exist, so their schedules stay as they are: {error}"
                    ));
                return Ok(());
            }
        };
        let paused = match self.deps.store.pause_workflow_schedules(&missing).await {
            Ok(paused) => paused,
            Err(error) => {
                create_logger("scheduled-prompts").warn(&format!(
                    "Could not pause schedules of workflows that no longer exist: {error}"
                ));
                if !self.deps.store.is_durable() {
                    self.stop();
                    create_logger("scheduled-prompts").warn(
                        "Scheduled prompts are stopped because their durability is unknown. Restart the controller before changing or dispatching schedules.",
                    );
                }
                return Ok(());
            }
        };
        if !paused.is_empty() {
            create_logger("scheduled-prompts").warn(&format!(
                "Paused {} schedule(s) of workflows that no longer exist: {}",
                paused.len(),
                paused.join(", ")
            ));
        }
        Ok(())
    }

    pub fn is_published_workflow_schedule(&self, id: &str) -> bool {
        self.deps.store.has_workflow_grant(id)
    }
    pub fn revoke_workflow_admissions(&self) {
        self.workflows.cancel_all();
    }

    pub fn bind_workflow_dispatch(&self, dispatch: Rc<dyn ScheduledWorkflowDispatch>) -> bool {
        self.workflows.dispatch.set(dispatch).is_ok()
    }

    pub async fn preview_workflow_schedule(
        &self,
        config: WorkflowScheduleConfig,
        signal: &CancellationToken,
    ) -> ExecutorResult<WorkflowSchedulePreviewResponse> {
        let config = validate_config(config, self.deps.clock.now_ms())?;
        self.preview_workflow_plan(&config, signal).await
    }

    pub async fn preview_workflow_schedule_update(
        &self,
        request: PreviewWorkflowScheduleUpdateRequest,
        signal: &CancellationToken,
    ) -> ExecutorResult<WorkflowSchedulePreviewResponse> {
        if signal.is_cancelled() {
            return Err(validation_error("Workflow schedule preview was cancelled.").into());
        }
        let expected_revision = request.expected_revision.get();
        let validated = self.validate_workflow_update_target(
            &request.id,
            expected_revision,
            request.expected_workflow_revision,
            request.config,
        )?;
        self.workflows.assert_approver(&validated.grant)?;
        let preview = self
            .preview_workflow_plan(&validated.config, signal)
            .await?;
        if signal.is_cancelled() {
            return Err(validation_error("Workflow schedule preview was cancelled.").into());
        }
        let _head = self
            .workflows
            .retain_update_head(&validated.config, signal)
            .await?;
        if signal.is_cancelled() {
            return Err(validation_error("Workflow schedule preview was cancelled.").into());
        }
        let current = self.validate_workflow_update_target(
            &request.id,
            expected_revision,
            request.expected_workflow_revision,
            validated.config,
        )?;
        self.workflows.assert_approver(&current.grant)?;
        let config_digest = workflow_schedule_update_digest(
            &request.id,
            expected_revision,
            request.expected_workflow_revision,
            &preview.config_digest,
        );
        Ok(WorkflowSchedulePreviewResponse {
            config_digest,
            preview: preview.preview,
        })
    }

    async fn preview_workflow_plan(
        &self,
        config: &WorkflowScheduleConfig,
        signal: &CancellationToken,
    ) -> ExecutorResult<WorkflowSchedulePreviewResponse> {
        let preview = self.workflows.dispatch()?.preview(config, signal).await?;
        let config_digest = WorkflowScheduleGrant::digest(config, &preview.preview_digest);
        Ok(WorkflowSchedulePreviewResponse {
            config_digest,
            preview,
        })
    }

    pub async fn create_workflow_schedule_checked(
        self: &Rc<Self>,
        request: CreateWorkflowScheduleRequest,
        approver: WorkflowScheduleApprover,
        signal: &CancellationToken,
        admit: impl FnOnce() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        self.workflows
            .assert_approver_for(&approver.actor, approver.credential_revision)?;
        let config = validate_config(request.config, self.deps.clock.now_ms())?;
        let preview = self.preview_workflow_plan(&config, signal).await?;
        if preview.config_digest != request.config_digest {
            return Err(validation_error(
                "The workflow schedule changed. Preview it again before enabling.",
            )
            .into());
        }
        self.with_schedule_lock(|| async {
            let now = self.deps.clock.now_ms();
            self.reconcile_missed(now, false).await?;
            let config = validate_config(config, now)?;
            let _revision = self
                .workflows
                .dispatch()?
                .retain_pinned_revision(&config, signal)
                .await?;
            if self.stopped.get() {
                return Err(validation_error("The scheduler is stopping.").into());
            }
            let grant = workflow_schedule_grant(config, &preview, &approver);
            let config = &grant.config;
            let prompt = prompt_from_definition(
                Uuid::new_v4().to_string(),
                ScheduledPromptDefinitionInput {
                    name: config.name.clone(),
                    schedule: config.schedule.clone(),
                    target: ScheduledPromptTarget::PublishedWorkflow(Box::new(
                        PublishedWorkflowScheduledPromptTarget {
                            definition_id: config.definition_id.clone(),
                            revision: config.revision,
                            target: config.target.clone(),
                            inputs: config.inputs.clone(),
                            budget: config.budget.clone(),
                            remaining_firings: config.max_firings,
                        },
                    )),
                    prompt: "Published workflow".into(),
                },
                now,
                None,
            )?;
            let actor = grant.actor.clone();
            let credential_revision = grant.credential_revision;
            let persisted = self
                .deps
                .store
                .create_workflow(
                    prompt.clone(),
                    request.expected_revision.get(),
                    grant,
                    || {
                        self.admit_workflow_schedule(
                            &actor,
                            credential_revision,
                            None,
                            signal,
                            admit,
                        )
                        .map_err(Into::into)
                    },
                )
                .await;
            self.finish_creation(prompt, persisted).await
        })
        .await
    }

    pub async fn update_workflow_schedule_checked(
        self: &Rc<Self>,
        request: UpdateWorkflowScheduleRequest,
        approver: WorkflowScheduleApprover,
        signal: &CancellationToken,
        admit: impl FnOnce() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        self.workflows
            .assert_approver_for(&approver.actor, approver.credential_revision)?;
        if signal.is_cancelled() {
            return Err(validation_error("Workflow schedule admission was cancelled.").into());
        }
        let expected_revision = request.expected_revision.get();
        let validated = self.validate_workflow_update_target(
            &request.id,
            expected_revision,
            request.expected_workflow_revision,
            request.config,
        )?;
        self.workflows.assert_approver(&validated.grant)?;
        let preview = self
            .preview_workflow_plan(&validated.config, signal)
            .await?;
        if signal.is_cancelled() {
            return Err(validation_error("Workflow schedule admission was cancelled.").into());
        }
        let config_digest = workflow_schedule_update_digest(
            &request.id,
            expected_revision,
            request.expected_workflow_revision,
            &preview.config_digest,
        );
        if config_digest != request.config_digest {
            return Err(validation_error(
                "The workflow schedule changed. Preview it again before saving.",
            )
            .into());
        }
        self.with_schedule_lock(|| async {
            let now = self.deps.clock.now_ms();
            self.reconcile_missed(now, false).await?;
            if self.stopped.get() {
                return Err(validation_error("The scheduler is stopping.").into());
            }
            let _head = self
                .workflows
                .retain_update_head(&validated.config, signal)
                .await?;
            if self.stopped.get() || signal.is_cancelled() {
                return Err(validation_error("Workflow schedule admission was cancelled.").into());
            }
            let current = self.validate_workflow_update_target(
                &request.id,
                expected_revision,
                request.expected_workflow_revision,
                validated.config,
            )?;
            self.workflows.assert_approver(&current.grant)?;
            self.workflows
                .assert_approver_for(&approver.actor, approver.credential_revision)?;
            let WorkflowScheduleUpdateTarget {
                prompt,
                grant: prior_grant,
                config,
            } = current;
            let grant = workflow_schedule_grant(config, &preview, &approver);
            let config = &grant.config;
            let mut replacement = prompt;
            let ScheduledPromptTarget::PublishedWorkflow(target) = &mut replacement.target else {
                return Err(workflow_consent_error().into());
            };
            target.revision = config.revision;
            target.target = config.target.clone();
            target.inputs = config.inputs.clone();
            target.budget = config.budget.clone();
            replacement.updated_at = to_iso_string(now)?;
            let actor = approver.actor.clone();
            let credential_revision = approver.credential_revision;
            let persisted = self
                .deps
                .store
                .update_workflow(
                    replacement.clone(),
                    expected_revision,
                    request.expected_workflow_revision,
                    grant,
                    || {
                        self.admit_workflow_schedule(
                            &actor,
                            credential_revision,
                            Some(&prior_grant),
                            signal,
                            admit,
                        )
                        .map_err(Into::into)
                    },
                )
                .await;
            if let Err(error) = persisted {
                let error: Box<dyn std::error::Error> = error.into();
                if error
                    .downcast_ref::<ScheduledPromptWriteError>()
                    .is_some_and(|failure| failure.renamed)
                {
                    return Err(ScheduledPromptUpdateOutcomeUnknownError {
                        schedule_id: replacement.id,
                        cause: error,
                    }
                    .into());
                }
                return Err(error);
            }
            self.stop_job(&replacement.id);
            if replacement.enabled
                && let Err(error) = self.register(&replacement)
            {
                self.emit_invalidated(ScheduledPromptsInvalidationReason::Updated);
                return Err(ScheduledPromptUpdateOutcomeUnknownError {
                    schedule_id: replacement.id,
                    cause: error,
                }
                .into());
            }
            self.emit_invalidated(ScheduledPromptsInvalidationReason::Updated);
            Ok(ScheduledPromptCreationResult {
                scheduled_prompt: replacement,
                snapshot: self.snapshot(),
            })
        })
        .await
    }

    fn validate_workflow_update_target(
        &self,
        id: &str,
        expected_revision: u64,
        expected_workflow_revision: u32,
        config: WorkflowScheduleConfig,
    ) -> ExecutorResult<WorkflowScheduleUpdateTarget> {
        let prompt = self.deps.store.get(id).ok_or_else(prompt_not_found)?;
        let grant = self
            .deps
            .store
            .workflow_grant(id)
            .ok_or_else(workflow_consent_error)?;
        if self.deps.store.revision() != expected_revision {
            return Err(workflow_schedule_revision_conflict(
                "Scheduled prompts changed; refresh and try again",
            )
            .into());
        }
        let ScheduledPromptTarget::PublishedWorkflow(target) = &prompt.target else {
            return Err(workflow_consent_error().into());
        };
        if target.revision != expected_workflow_revision {
            return Err(workflow_schedule_revision_conflict(
                "The scheduled workflow save changed; refresh and try again",
            )
            .into());
        }
        if grant.pending_slot.is_some() {
            return Err(workflow_update_pending_error().into());
        }
        if !grant.matches(&prompt) {
            return Err(workflow_consent_error().into());
        }
        let config = validate_update_config(config, &prompt, target)?;
        Ok(WorkflowScheduleUpdateTarget {
            prompt,
            grant,
            config,
        })
    }

    fn admit_workflow_schedule(
        &self,
        actor: &str,
        credential_revision: Option<u64>,
        prior: Option<&WorkflowScheduleGrant>,
        signal: &CancellationToken,
        admit: impl FnOnce() -> ExecutorResult<()>,
    ) -> ExecutorResult<()> {
        if self.stopped.get() || signal.is_cancelled() {
            return Err(validation_error("Workflow schedule admission was cancelled.").into());
        }
        self.workflows
            .assert_approver_for(actor, credential_revision)?;
        if let Some(grant) = prior {
            self.workflows.assert_approver(grant)?;
        }
        admit()
    }
}

fn workflow_schedule_grant(
    config: WorkflowScheduleConfig,
    preview: &WorkflowSchedulePreviewResponse,
    approver: &WorkflowScheduleApprover,
) -> WorkflowScheduleGrant {
    let mut grant = WorkflowScheduleGrant {
        executors: [config.target.executor_id.clone()].into_iter().collect(),
        providers: Default::default(),
        actor: approver.actor.clone(),
        username: approver.username.clone(),
        credential_revision: approver.credential_revision,
        plan_digest: preview.preview.preview_digest.clone(),
        config_digest: preview.config_digest.clone(),
        config,
        pending_slot: None,
    };
    for action in &preview.preview.actions {
        grant
            .executors
            .extend(action.settings.executor_id.iter().cloned());
        grant
            .providers
            .extend(action.settings.api_provider_id.iter().cloned());
    }
    grant
}

fn workflow_schedule_update_digest(
    id: &str,
    expected_revision: u64,
    expected_workflow_revision: u32,
    config_digest: &str,
) -> String {
    workflow_json_digest(json!([
        "workflow-schedule-update-v1",
        id,
        expected_revision,
        expected_workflow_revision,
        config_digest,
    ]))
}

fn workflow_consent_error() -> ScheduledPromptDomainError {
    ScheduledPromptDomainError::new(
        "WORKFLOW_VALIDATION_FAILED",
        "Workflow schedules require a valid, finite stored browser consent.",
        400,
    )
}

fn workflow_update_pending_error() -> ScheduledPromptDomainError {
    ScheduledPromptDomainError::new(
        "WORKFLOW_CONFLICT",
        "The workflow schedule has a pending firing; wait for it to settle before updating",
        409,
    )
}

fn workflow_schedule_revision_conflict(message: &str) -> ScheduledPromptDomainError {
    let mut error =
        ScheduledPromptDomainError::new("SCHEDULED_PROMPT_REVISION_CONFLICT", message, 409);
    error.retryable = true;
    error
}

fn validate_schedule_target(config: &WorkflowScheduleConfig) -> ExecutorResult<()> {
    let target = &config.target;
    if target.model_spec.as_ref().is_some_and(|model| {
        model.executor_id != target.executor_id || model.agent_id != target.agent_id
    }) || target.project_spec.as_ref().is_some_and(|project| {
        project.executor_id != target.executor_id || project.project_path != target.project_path
    }) {
        return Err(validation_error("Workflow schedule selections must match the target.").into());
    }
    Ok(())
}

fn validate_config_shape(
    mut config: WorkflowScheduleConfig,
) -> ExecutorResult<WorkflowScheduleConfig> {
    validate_schedule_target(&config)?;
    let valid_instant = |text: &str| is_minute_aligned_iso(&json!(text));
    let (first, valid_cadence) = match &config.schedule {
        ScheduledPromptScheduleInput::Once(schedule) => {
            (&schedule.run_at_utc, config.max_firings == 1)
        }
        ScheduledPromptScheduleInput::Recurring(schedule) => (
            &schedule.first_run_at_utc,
            is_scheduled_prompt_interval_minutes(&json!(schedule.interval_minutes))
                && schedule
                    .end_at_utc
                    .as_ref()
                    .is_none_or(|end| valid_instant(end) && end >= &schedule.first_run_at_utc),
        ),
    };
    if !valid_instant(first)
        || !valid_cadence
        || !(1..=MAX_WORKFLOW_SCHEDULE_FIRINGS).contains(&config.max_firings)
        || serde_json::to_string(&config.inputs)?.len() > MAX_WORKFLOW_SCHEDULE_INPUT_BYTES
    {
        return Err(validation_error(
            "Invalid workflow schedule cadence, firing allowance, or inputs.",
        )
        .into());
    }
    if let Some(name) = config.name.take() {
        let name = normalize_scheduled_prompt_name(Some(&json!(name)));
        if name.is_null() {
            return Err(validation_error("Invalid workflow schedule name.").into());
        }
        config.name = name.as_option().cloned();
    }
    Ok(config)
}

fn validate_config(
    config: WorkflowScheduleConfig,
    now: i64,
) -> ExecutorResult<WorkflowScheduleConfig> {
    let config = validate_config_shape(config)?;
    let first = match &config.schedule {
        ScheduledPromptScheduleInput::Once(schedule) => &schedule.run_at_utc,
        ScheduledPromptScheduleInput::Recurring(schedule) => &schedule.first_run_at_utc,
    };
    if parse_iso_timestamp(first).is_none_or(|first| first < next_minute(now)) {
        return Err(validation_error(
            "Invalid workflow schedule cadence, firing allowance, or inputs.",
        )
        .into());
    }
    Ok(config)
}

fn validate_update_config(
    config: WorkflowScheduleConfig,
    prompt: &ScheduledPrompt,
    target: &PublishedWorkflowScheduledPromptTarget,
) -> ExecutorResult<WorkflowScheduleConfig> {
    if target.remaining_firings == 0 {
        return Err(validation_error(
            "This workflow schedule has no remaining firings. Preview a new schedule.",
        )
        .into());
    }
    let config = validate_config_shape(config)?;
    if config.definition_id != target.definition_id {
        return Err(validation_error(
            "A workflow schedule update must keep its workflow definition.",
        )
        .into());
    }
    if config.name != prompt.name {
        return Err(validation_error("A workflow schedule update cannot change its name.").into());
    }
    let schedule_matches = match (&config.schedule, &prompt.schedule) {
        (ScheduledPromptScheduleInput::Once(proposed), ScheduledPromptSchedule::Once(saved)) => {
            proposed.run_at_utc == saved.next_run_at
        }
        (
            ScheduledPromptScheduleInput::Recurring(proposed),
            ScheduledPromptSchedule::Recurring(saved),
        ) => {
            proposed.first_run_at_utc == saved.next_run_at
                && proposed.interval_minutes == saved.interval_minutes
                && proposed.end_at_utc == saved.end_at
        }
        _ => false,
    };
    if !schedule_matches {
        return Err(validation_error(
            "A workflow schedule update cannot change its schedule, interval, end, or next run.",
        )
        .into());
    }
    if config.max_firings != target.remaining_firings {
        return Err(validation_error(
            "A workflow schedule update must keep its remaining firing allowance.",
        )
        .into());
    }
    Ok(config)
}
