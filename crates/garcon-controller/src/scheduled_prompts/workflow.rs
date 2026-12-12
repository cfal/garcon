use std::rc::{Rc, Weak};

use async_trait::async_trait;
use garcon_base::domain_error::DomainError;
use garcon_contract::{
    error_codes::ErrorCode,
    scheduled_prompts::WorkflowScheduleConfig,
    workflows::{WorkflowPreviewResponse, WorkflowRunOrigin, workflow_json_digest},
};
use garcon_execution::scheduled_prompts::scheduler::ScheduledWorkflowDispatch;
use garcon_interface::resources::ExecutorResult;
use garcon_stores::{scheduled_prompts::store::WorkflowScheduleGrant, workflows::records::Receipt};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::workflows::{
    TriggeredWorkflowPreview, TriggeredWorkflowStart, WorkflowFeatures, WorkflowRunService,
};

pub(super) struct WorkflowDispatch(Weak<WorkflowRunService>);

impl WorkflowDispatch {
    pub(super) fn new(workflows: &WorkflowFeatures) -> Self {
        Self(
            workflows
                .run_service()
                .map_or_else(Weak::new, |runs| Rc::downgrade(&runs)),
        )
    }

    fn service(&self) -> ExecutorResult<Rc<WorkflowRunService>> {
        self.0.upgrade().ok_or_else(|| {
            DomainError::new(
                ErrorCode::WORKFLOW_CONFLICT,
                "The workflow run service is unavailable.",
                409,
                false,
            )
            .into()
        })
    }
}

#[async_trait(?Send)]
impl ScheduledWorkflowDispatch for WorkflowDispatch {
    async fn preview(
        &self,
        config: &WorkflowScheduleConfig,
        signal: &CancellationToken,
    ) -> ExecutorResult<WorkflowPreviewResponse> {
        self.service()?
            .preview_triggered(
                TriggeredWorkflowPreview {
                    definition_id: config.definition_id.clone(),
                    revision: config.revision,
                    target: config.target.clone(),
                    inputs: config.inputs.clone(),
                    budget: config.budget.clone(),
                },
                signal,
            )
            .await
    }

    async fn start(
        &self,
        grant: WorkflowScheduleGrant,
        schedule_id: String,
        slot_utc: String,
        signal: &CancellationToken,
    ) -> ExecutorResult<String> {
        let config = grant.config;
        let operation_id = workflow_json_digest(json!([
            "schedule",
            schedule_id,
            config.definition_id,
            config.revision,
            slot_utc
        ]));
        let intent_digest = workflow_json_digest(json!([
            "workflow-schedule-v1",
            operation_id,
            grant.config_digest
        ]));
        let receipt = Receipt {
            actor: grant.actor.clone(),
            operation_id,
            intent_digest,
        };
        let run = self
            .service()?
            .start_triggered(
                TriggeredWorkflowStart {
                    actor: grant.actor,
                    actor_username: grant.username,
                    definition_id: config.definition_id,
                    revision: config.revision,
                    target: config.target,
                    inputs: config.inputs,
                    budget: config.budget,
                    preview_digest: grant.plan_digest,
                    origin: WorkflowRunOrigin::Schedule {
                        schedule_id,
                        slot_utc,
                    },
                    receipt,
                },
                signal,
            )
            .await?;
        Ok(run.run_id)
    }
}
