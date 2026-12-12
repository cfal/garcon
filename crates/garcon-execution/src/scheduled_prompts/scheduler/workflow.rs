use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use async_trait::async_trait;
use garcon_base::reference_retention::ReferenceLease;
use garcon_contract::{
    scheduled_prompts::{
        CreateWorkflowScheduleRequest, MAX_WORKFLOW_SCHEDULE_FIRINGS,
        MAX_WORKFLOW_SCHEDULE_INPUT_BYTES, PublishedWorkflowScheduledPromptTarget,
        ScheduledPromptDefinitionInput, ScheduledPromptScheduleInput, ScheduledPromptTarget,
        WorkflowScheduleConfig, WorkflowSchedulePreviewResponse, is_minute_aligned_iso,
        is_scheduled_prompt_interval_minutes, normalize_scheduled_prompt_name,
    },
    workflows::WorkflowPreviewResponse,
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::clock::parse_iso_timestamp;
use garcon_stores::scheduled_prompts::store::{
    ScheduledPromptStore, ScheduledPromptWriteError, WorkflowScheduleGrant,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    ScheduledPromptCreationOutcomeUnknownError, ScheduledPromptCreationResult,
    ScheduledPromptScheduler, ScheduledPromptsInvalidationReason, next_minute,
    prompt_from_definition, validation_error,
};

pub struct WorkflowScheduleApprover {
    pub actor: String,
    pub username: Option<String>,
    pub credential_revision: Option<u64>,
}

#[async_trait(?Send)]
pub trait ScheduledWorkflowDispatch {
    fn assert_approver(&self, actor: &str, credential_revision: Option<u64>) -> ExecutorResult<()>;

    async fn preview(
        &self,
        config: &WorkflowScheduleConfig,
        signal: &CancellationToken,
    ) -> ExecutorResult<WorkflowPreviewResponse>;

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
    pub(super) fn assert_approver(&self, grant: &WorkflowScheduleGrant) -> ExecutorResult<()> {
        self.dispatch()?
            .assert_approver(&grant.actor, grant.credential_revision)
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

    pub(super) fn cancel_all(&self) {
        for token in self.admitting.borrow().values() {
            token.cancel();
        }
    }

    pub(super) async fn revalidate(
        &self,
        grant: &WorkflowScheduleGrant,
        signal: &CancellationToken,
    ) -> ExecutorResult<()> {
        self.dispatch()?
            .assert_approver(&grant.actor, grant.credential_revision)?;
        let preview = self.dispatch()?.preview(&grant.config, signal).await?;
        if preview.preview_digest != grant.plan_digest {
            return Err(validation_error(
                "The approved workflow launch plan changed. Preview a new schedule.",
            )
            .into());
        }
        Ok(())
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
        self.assert_approver(&grant)?;
        self.dispatch()?
            .start(grant, id.to_owned(), slot.to_owned(), signal)
            .await
    }
}

impl ScheduledPromptScheduler {
    pub fn is_published_workflow_schedule(&self, id: &str) -> bool {
        self.deps.store.workflow_grant(id).is_some()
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

    pub async fn create_workflow_schedule(
        self: &Rc<Self>,
        request: CreateWorkflowScheduleRequest,
        approver: WorkflowScheduleApprover,
        signal: &CancellationToken,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        self.create_workflow_schedule_checked(request, approver, signal, || Ok(()))
            .await
    }

    pub async fn create_workflow_schedule_checked(
        self: &Rc<Self>,
        request: CreateWorkflowScheduleRequest,
        approver: WorkflowScheduleApprover,
        signal: &CancellationToken,
        admit: impl FnOnce() -> ExecutorResult<()>,
    ) -> ExecutorResult<ScheduledPromptCreationResult> {
        self.workflows
            .dispatch()?
            .assert_approver(&approver.actor, approver.credential_revision)?;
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
            if self.stopped.get() {
                return Err(validation_error("The scheduler is stopping.").into());
            }
            let mut grant = WorkflowScheduleGrant {
                executors: [config.target.executor_id.clone()].into_iter().collect(),
                providers: Default::default(),
                actor: approver.actor,
                username: approver.username,
                credential_revision: approver.credential_revision,
                plan_digest: preview.preview.preview_digest,
                config_digest: preview.config_digest,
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
            if let Err(error) = self
                .deps
                .store
                .create_workflow(
                    prompt.clone(),
                    request.expected_revision.get(),
                    grant,
                    || {
                        if self.stopped.get() || signal.is_cancelled() {
                            return Err(validation_error(
                                "Workflow schedule admission was cancelled.",
                            )
                            .into());
                        }
                        let check = || -> ExecutorResult<()> {
                            self.workflows
                                .dispatch()?
                                .assert_approver(&actor, credential_revision)?;
                            admit()
                        };
                        check().map_err(Into::into)
                    },
                )
                .await
            {
                let error: Box<dyn std::error::Error> = error.into();
                if error
                    .downcast_ref::<ScheduledPromptWriteError>()
                    .is_some_and(|failure| failure.renamed)
                {
                    return Err(ScheduledPromptCreationOutcomeUnknownError {
                        schedule_id: prompt.id,
                        cause: error,
                    }
                    .into());
                }
                return Err(error);
            }
            if let Err(error) = self.register(&prompt) {
                if let Err(cause) = self
                    .deps
                    .store
                    .remove(&prompt.id, self.deps.store.revision())
                    .await
                {
                    return Err(ScheduledPromptCreationOutcomeUnknownError {
                        schedule_id: prompt.id,
                        cause: cause.into(),
                    }
                    .into());
                }
                return Err(error);
            }
            self.emit_invalidated(ScheduledPromptsInvalidationReason::Created);
            Ok(ScheduledPromptCreationResult {
                scheduled_prompt: prompt,
                snapshot: self.snapshot(),
            })
        })
        .await
    }
}

fn validate_config(
    mut config: WorkflowScheduleConfig,
    now: i64,
) -> ExecutorResult<WorkflowScheduleConfig> {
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
        || parse_iso_timestamp(first).is_none_or(|first| first < next_minute(now))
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
