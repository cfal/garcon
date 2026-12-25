use std::rc::{Rc, Weak};

use async_trait::async_trait;
use garcon_base::reference_retention::ReferenceLease;
use garcon_contract::{
    error_codes::ErrorCode,
    scheduled_prompts::WorkflowScheduleConfig,
    workflows::{WorkflowPreviewResponse, WorkflowRunOrigin, workflow_json_digest},
};
use garcon_execution::scheduled_prompts::scheduler::ScheduledWorkflowDispatch;
use garcon_http::routes::workflow_approval::TriggerAuthority;
use garcon_interface::domain_error::DomainError;
use garcon_interface::resources::ExecutorResult;
use garcon_stores::{scheduled_prompts::store::WorkflowScheduleGrant, workflows::records::Receipt};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::workflows::{
    TriggeredWorkflowPreview, TriggeredWorkflowStart, WorkflowFeatures, WorkflowRunService,
};

pub(super) struct WorkflowDispatch {
    runs: Weak<WorkflowRunService>,
    authority: TriggerAuthority,
}

impl WorkflowDispatch {
    pub(super) fn new(workflows: &WorkflowFeatures, authority: TriggerAuthority) -> Self {
        Self {
            runs: workflows
                .run_service()
                .map_or_else(Weak::new, |runs| Rc::downgrade(&runs)),
            authority,
        }
    }

    fn service(&self) -> ExecutorResult<Rc<WorkflowRunService>> {
        self.runs.upgrade().ok_or_else(|| {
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

fn scheduled_launch(config: WorkflowScheduleConfig) -> TriggeredWorkflowPreview {
    TriggeredWorkflowPreview {
        definition_id: config.definition_id,
        revision: config.revision,
        target: config.target,
        inputs: config.inputs,
        budget: config.budget,
    }
}

fn start_identity(
    grant: &WorkflowScheduleGrant,
    schedule_id: String,
    slot_utc: String,
) -> (Receipt, WorkflowRunOrigin) {
    let operation_id = workflow_json_digest(json!([
        "schedule",
        schedule_id,
        grant.config.definition_id,
        grant.config.revision,
        slot_utc
    ]));
    let intent_digest = workflow_json_digest(json!([
        "workflow-schedule-v1",
        operation_id,
        grant.config_digest
    ]));
    (
        Receipt {
            actor: grant.actor.clone(),
            operation_id,
            intent_digest,
        },
        WorkflowRunOrigin::Schedule {
            schedule_id,
            slot_utc,
        },
    )
}

#[async_trait(?Send)]
impl ScheduledWorkflowDispatch for WorkflowDispatch {
    fn assert_approver(&self, actor: &str, credential_revision: Option<u64>) -> ExecutorResult<()> {
        if !self.authority.is_current(actor, credential_revision) {
            return Err(DomainError::new(
                ErrorCode::WORKFLOW_CONFLICT,
                "The schedule approver is no longer authorized. Preview and enroll a new schedule.",
                409,
                false,
            )
            .into());
        }
        Ok(())
    }

    async fn missing_workflows(&self, definition_ids: Vec<String>) -> ExecutorResult<Vec<String>> {
        let Some(runs) = self.runs.upgrade() else {
            return Ok(Vec::new());
        };
        runs.missing_workflows(definition_ids).await
    }
    async fn preview(
        &self,
        config: &WorkflowScheduleConfig,
        signal: &CancellationToken,
    ) -> ExecutorResult<WorkflowPreviewResponse> {
        self.service()?
            .preview_triggered(scheduled_launch(config.clone()), signal)
            .await
    }

    async fn start(
        &self,
        grant: WorkflowScheduleGrant,
        schedule_id: String,
        slot_utc: String,
        signal: &CancellationToken,
    ) -> ExecutorResult<String> {
        let (receipt, origin) = start_identity(&grant, schedule_id, slot_utc);
        let config = grant.config;
        let run = self
            .service()?
            .start_triggered(
                TriggeredWorkflowStart {
                    actor: grant.actor,
                    actor_username: grant.username,
                    launch: scheduled_launch(config),
                    preview_digest: grant.plan_digest,
                    origin,
                    receipt,
                },
                signal,
            )
            .await?;
        Ok(run.run_id)
    }

    async fn close_interrupted(
        &self,
        grant: &WorkflowScheduleGrant,
        id: &str,
        slot: &str,
    ) -> ExecutorResult<Option<String>> {
        let (receipt, origin) = start_identity(grant, id.to_owned(), slot.to_owned());
        self.service()?
            .close_triggered_start(
                receipt,
                grant.config.definition_id.clone(),
                grant.config.revision,
                origin,
            )
            .await
    }

    async fn retain_pinned_revision(
        &self,
        config: &WorkflowScheduleConfig,
        signal: &CancellationToken,
    ) -> ExecutorResult<ReferenceLease> {
        self.service()?
            .retain_pinned_revision(config.definition_id.clone(), config.revision, signal)
            .await
    }

    async fn retain_update_head(
        &self,
        config: &WorkflowScheduleConfig,
        signal: &CancellationToken,
    ) -> ExecutorResult<ReferenceLease> {
        self.service()?
            .retain_definition_head(config.definition_id.clone(), config.revision, signal)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use garcon_contract::workflows::WorkflowValidateRequest;

    #[test]
    fn scheduled_route_reaches_inherited_action_settings() {
        garcon_eval_client::install_host(&garcon_cases::evaluation_host()).unwrap();
        let config: WorkflowScheduleConfig = serde_json::from_value(json!({
            "definitionId":"example","revision":1,"inputs":{},"budget":{"maxLaunches":1},
            "schedule":{"type":"once","runAtUtc":"2030-01-01T09:00:00.000Z"},"maxFirings":1,
            "target":{
                "executorId":"remote","agentId":"agent-a","projectPath":"/project",
                "modelSpec":{"kind":"model","executorId":"remote","agentId":"agent-a",
                    "model":"chosen","apiProviderId":"provider-a","modelEndpointId":"endpoint-a","thinkingMode":"high"},
                "projectSpec":{"kind":"project","executorId":"remote","projectPath":"/project"}
            }
        })).unwrap();
        let launch = scheduled_launch(
            garcon_js::json::from_slice(&serde_json::to_vec(&config).unwrap()).unwrap(),
        );
        let request: WorkflowValidateRequest = serde_json::from_value(json!({
            "draftRevision":1,"bundle":{
                "entry":"main.py","semanticsVersion":garcon_workflows::SEMANTICS_VERSION,
                "files":{"main.py":"async def run(wf, inputs):\n    return await wf.start_chat_blocking('Draft', name='write')\nworkflow(name='Example', run=run)\n"}
            }
        })).unwrap();
        let validated = garcon_workflows::validate_for_target(
            &request,
            Some(launch.target),
            Some(&launch.inputs),
            &garcon_workflows::Interrupt::new(),
        );
        let program = validated.program.unwrap();
        let settings = &program.actions[0].settings;
        assert_eq!(settings.executor_id.as_deref(), Some("remote"));
        assert_eq!(settings.project_path.as_deref(), Some("/project"));
        assert_eq!(settings.agent_id.as_deref(), Some("agent-a"));
        assert_eq!(settings.model.as_deref(), Some("chosen"));
        assert_eq!(settings.api_provider_id.as_deref(), Some("provider-a"));
        assert_eq!(settings.model_endpoint_id.as_deref(), Some("endpoint-a"));
        assert_eq!(json!(settings.thinking_mode), "high");
    }
}
