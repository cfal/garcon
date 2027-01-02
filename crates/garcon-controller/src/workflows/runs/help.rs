use super::*;
use crate::workflows::driver::rights::{APPROVAL, Rights};
use garcon_contract::{
    script::{ScriptCall, ScriptObject},
    script_permissions::ScriptApprovalPresentation,
    workflows::{WorkflowOperationStatus, validate_workflow_decision},
};
use garcon_stores::workflows::records::{LinkedOperation, SelectionBinding, WorkflowChatRights};

#[derive(PartialEq)]
pub(crate) enum WorkflowHelp {
    Answer {
        question: String,
        choice: String,
        fields: WorkflowData,
        selections: Vec<SelectionBinding>,
    },
    Retry {
        step: String,
        attempt: u32,
        exact: bool,
    },
}

impl WorkflowRunService {
    pub(crate) async fn plan_help(
        &self,
        id: &str,
        call: &ScriptCall,
        disclose: impl Fn(&WorkflowChatRights) -> bool,
    ) -> Result<(WorkflowHelp, ScriptApprovalPresentation), String> {
        let run = self
            .run_detail_record(id)
            .await
            .map_err(|_| "Workflow unavailable.")?;
        let stored = run
            .snapshot
            .chat_rights
            .as_ref()
            .ok_or("This workflow has no starting chat.")?;
        if !disclose(stored) {
            return Err("This chat no longer has access to the workflow details.".into());
        }
        let key = match call {
            ScriptCall::AnswerChildWorkflow { question_id, .. } => question_id,
            ScriptCall::RetryChildWorkflow { step_id, .. } => step_id,
            _ => return Err("Unknown workflow operation.".into()),
        };
        let step = self
            .journal
            .operation(id.into(), key.clone())
            .await
            .map_err(|_| "Workflow unavailable.")?
            .ok_or("This workflow has no such step.")?;
        let action = run
            .snapshot
            .program
            .actions
            .iter()
            .find(|a| a.id == step.record.action_id);
        let mut details = vec![format!("Run {id}"), format!("Step {key}")];
        let (help, verb) = match call {
            ScriptCall::AnswerChildWorkflow { choice, fields, .. } => {
                if step.record.kind != WorkflowOperationKind::UserDecision
                    || run.pending_bypass.contains_key(key)
                {
                    return Err("Only a person can approve bypass in the run view.".into());
                }
                if step.record.status != WorkflowOperationStatus::Pending {
                    return Err("This question has already been answered or closed.".into());
                }
                let action = action.ok_or("The question is unavailable.")?;
                let answer = self
                    .plan_answer(&run, &step, action, choice, fields)
                    .await?;
                self.driver.rights(stored)?;
                let question = step
                    .record
                    .data
                    .get("prompt")
                    .and_then(Value::as_str)
                    .or(action.prompt.as_deref())
                    .unwrap_or(&action.id);
                details.push(format!("Question: {question}"));
                details.push(format!(
                    "Answer: {}",
                    serde_json::json!({"choice":choice,"fields":fields})
                ));
                (answer, "Answer question in")
            }
            ScriptCall::RetryChildWorkflow { attempt, .. } => {
                if !step
                    .attempts
                    .last()
                    .is_some_and(|a| a.can_retry && a.number == *attempt)
                {
                    return Err("This attempt cannot be retried. Check get_child_workflow.".into());
                }
                details.push(format!(
                    "Retry attempt {attempt} of {}",
                    step.record.action_id
                ));
                self.journal
                    .check_chat_retry(id.to_owned(), key.clone())
                    .await
                    .map_err(|e| e.message)?;
                let rights = self.driver.rights(stored).map_err(|reason| match reason {
                    APPROVAL => "This chat’s rule for running child chats changed after the workflow started. The run waits until a person sets it back to Allow. No retry was counted.",
                    other => other,
                })?;
                let exact = Self::retry_details(&rights, &step, action, &mut details)?;
                (
                    WorkflowHelp::Retry {
                        step: key.clone(),
                        attempt: *attempt,
                        exact,
                    },
                    "Retry step in",
                )
            }
            _ => return Err("Unknown workflow operation.".into()),
        };
        if !disclose(stored) {
            return Err("This chat no longer has access to the workflow details.".into());
        }
        Ok((
            help,
            ScriptApprovalPresentation {
                summary: format!("{verb} workflow {}", run.summary.name),
                details,
                snippet: None,
                workflow: None,
            },
        ))
    }

    fn retry_details(
        rights: &Rights<'_>,
        step: &LinkedOperation,
        action: Option<&WorkflowAction>,
        details: &mut Vec<String>,
    ) -> Result<bool, String> {
        let settings = step
            .attempts
            .last()
            .and_then(|a| a.resolved_settings.as_ref());
        let prompt = step
            .record
            .data
            .get("prompt")
            .and_then(Value::as_str)
            .or_else(|| action.and_then(|a| a.prompt.as_deref().or(a.script.as_deref())));
        if step.record.kind == WorkflowOperationKind::Shell
            || action.is_some_and(|a| a.kind == WorkflowActionKind::Shell)
            || settings.and_then(|s| s.agent_id.as_deref()) == Some("shell")
        {
            let missing = "A person must check the command and destination in the run view.";
            let settings = settings.ok_or(missing)?;
            let executor = settings.executor_id.as_deref().ok_or(missing)?;
            let folder = settings.project_path.as_deref().ok_or(missing)?;
            let command = action
                .and_then(|a| a.script.as_deref())
                .or(prompt)
                .ok_or(missing)?;
            let data = if step.record.origin
                == garcon_stores::workflows::records::OperationOrigin::RunOnly
            {
                Some(serde_json::json!(step.record.data))
            } else {
                step.record.data.get("data").cloned()
            };
            let input = data
                .as_ref()
                .map_or_else(|| "{}".to_owned(), super::super::driver::canonical_input);
            details.push(format!("GARCON_WORKFLOW_INPUT_JSON: {input}"));
            if data.is_some()
                && step
                    .record
                    .causes
                    .iter()
                    .any(|cause| !matches!(cause, garcon_contract::workflows::WorkflowCause::Entry))
            {
                details.push("The command input may include results from earlier steps.".into());
            }
            details.push(format!("Command: {command}"));
            details.push(format!("Executor: {executor}"));
            details.push(format!("Folder: {folder}"));
            rights.target(executor)?;
            return Ok(rights.command_needs_approval(executor));
        }
        if let Some(prompt) = prompt {
            details.push(format!("Prompt: {prompt}"));
        }
        details.push(format!("Inputs: {}", serde_json::json!(step.record.data)));
        Ok(false)
    }

    async fn plan_answer(
        &self,
        run: &RunDetail,
        step: &LinkedOperation,
        action: &WorkflowAction,
        choice: &str,
        values: &ScriptObject,
    ) -> Result<WorkflowHelp, String> {
        let schema = &workflow_decision_choice(action, choice)
            .ok_or("This choice is unavailable. Check get_child_workflow.")?
            .fields;
        let mut fields = WorkflowData::new();
        script::merge_fields(&mut fields, values, schema, None)?;
        validate_workflow_decision(action, choice, &fields)?;
        for (name, kind) in schema {
            if matches!(
                kind,
                WorkflowFieldType::Model
                    | WorkflowFieldType::Project
                    | WorkflowFieldType::ProjectAllowNew
            ) && !run.snapshot.inputs.iter().any(|(input, value)| {
                run.snapshot.program.inputs.get(input) == Some(kind)
                    && fields.get(name) == Some(value)
            }) {
                return Err(
                    "Only a person can select a new model or project in the run view.".into(),
                );
            }
        }
        let selections =
            super::super::launch::validate_selections(self.launch.as_ref(), schema, &fields)
                .await
                .map_err(|error| error.message)?;
        if !selections
            .iter()
            .all(|s| run.snapshot.targets.selections.contains(s))
        {
            return Err("A person must confirm the changed destination in the run view.".into());
        }
        Ok(WorkflowHelp::Answer {
            question: step.record.id.clone(),
            choice: choice.into(),
            fields,
            selections,
        })
    }

    pub(crate) async fn apply_help(
        &self,
        run_id: &garcon_contract::chat_id::ChatId,
        help: WorkflowHelp,
        receipt: Receipt,
        signal: &tokio_util::sync::CancellationToken,
    ) -> garcon_stores::workflows::errors::WorkflowResult<garcon_contract::script::ScriptCallResult>
    {
        use garcon_contract::script::{ScriptCallResult as Answer, WorkflowReceipt};
        let confirmation = WorkflowReceipt {
            run_id: run_id.clone(),
        };
        let result = match help {
            WorkflowHelp::Answer {
                question,
                choice,
                fields,
                selections,
            } => self
                .journal
                .decide_with_signal(
                    DecideRequest {
                        receipt,
                        run_id: run_id.to_string(),
                        operation_id: question,
                        choice_id: choice,
                        fields,
                        selections,
                        approve_bypass: false,
                        bypass_settings: None,
                    },
                    signal,
                )
                .await
                .map(|_| Answer::AnswerChildWorkflow(confirmation)),
            WorkflowHelp::Retry {
                step,
                attempt,
                exact,
            } => {
                let request = RetryRequest {
                    receipt,
                    run_id: run_id.to_string(),
                    operation_id: step,
                    attempt,
                };
                self.journal
                    .retry_with_signal(request, exact, signal)
                    .await
                    .map(|_| Answer::RetryChildWorkflow(confirmation))
            }
        };
        if result.is_ok() {
            self.driver.wake(run_id.as_str());
        }
        result
    }
}
