use garcon_contract::{
    garcon_ticket_result::TicketResultData,
    script::script_fits_encoded,
    workflow_workspace::{
        MAX_WORKFLOW_WORKSPACE_RESULT_BYTES, WORKFLOW_CAPTURE_CHECKPOINT_ACTION_ID,
        WorkflowChatAddress, WorkflowChatSummary, WorkflowPage, WorkflowScheduleOutcome,
        WorkflowTicketReadResult, WorkflowWorkspaceCall, WorkflowWorkspaceResult,
    },
    workflows::WorkflowOperationStatus,
};
use serde_json::{Value, json};

use super::{Engine, Rejection};
use crate::{
    data::record_value,
    identity::{CheckpointOrigin, Domain},
    journal::JournalEntry,
    sandbox::WorkspaceCall,
};

impl Engine {
    pub(super) fn apply_workspace(
        &mut self,
        index: usize,
        entry: &JournalEntry,
        result: &WorkflowWorkspaceResult<WorkflowChatAddress>,
    ) -> Result<(), Rejection> {
        let op = &self.ops[index];
        let call: WorkspaceCall =
            serde_json::from_value(record_value(&op.request.data)).map_err(|_| {
                Rejection::observation(format!("The workspace intent for {} is invalid.", op.id))
            })?;
        if !call.accepts(result)
            || !script_fits_encoded(result, MAX_WORKFLOW_WORKSPACE_RESULT_BYTES)
        {
            return Err(Rejection::observation(format!(
                "The workspace result for {} is out of bounds or does not match the call.",
                op.id
            )));
        }

        let reject_checkpoint = |message: &'static str| {
            if entry.checkpoint.is_some() {
                return Err(Rejection::observation(message));
            }
            Ok(())
        };
        if result.has_uncertain_effect() {
            reject_checkpoint("An uncertain workspace result cannot carry a checkpoint.")?;
            self.settle_problem(
                index,
                entry.attempt,
                WorkflowOperationStatus::Unknown,
                "The workspace effect is uncertain.",
            );
            return Ok(());
        }

        let value = match result {
            WorkflowWorkspaceResult::ListChats { items, page } => {
                reject_checkpoint("A listing cannot carry a checkpoint.")?;
                workspace_list_value(items, page)
            }
            WorkflowWorkspaceResult::ReadChat { window } => {
                reject_checkpoint("A workspace read cannot carry a checkpoint.")?;
                garcon_script::read_window_data(window).map_err(|_| invalid_read())?
            }
            WorkflowWorkspaceResult::SearchTranscripts { page } => {
                reject_checkpoint("A workspace read cannot carry a checkpoint.")?;
                let WorkflowWorkspaceCall::SearchTranscripts { request } = &call else {
                    return Err(Rejection::observation("Unexpected workspace read result."));
                };
                garcon_script::search_page_data(request, page).map_err(|_| invalid_read())?
            }
            WorkflowWorkspaceResult::SendMessage { recipients } => {
                reject_checkpoint("A workspace send cannot carry a checkpoint.")?;
                let recipients = garcon_script::message_receipt_data(recipients).map_err(|_| {
                    Rejection::observation("Could not encode the message delivery receipts.")
                })?;
                json!({"recipients": recipients})
            }
            WorkflowWorkspaceResult::ResumeAgent {
                chat_id, turn_id, ..
            } => {
                reject_checkpoint("A resumed turn cannot carry a checkpoint.")?;
                if let WorkflowChatAddress::Simulated(id) = chat_id {
                    self.host.issue_simulated_chat(id.clone(), turn_id.clone());
                }
                json!({"chat_id": chat_id, "turn_id": turn_id})
            }
            WorkflowWorkspaceResult::StopAgent {
                chat_id,
                turn_id,
                outcome,
            } => {
                reject_checkpoint("A stopped turn cannot carry a checkpoint.")?;
                let mut result = json!({"chat_id": chat_id, "outcome": outcome});
                if let Some(turn_id) = turn_id {
                    result["turn_id"] = json!(turn_id);
                }
                result
            }
            WorkflowWorkspaceResult::TicketRead { reply } => {
                reject_checkpoint("A ticket query cannot carry a checkpoint.")?;
                let data = match reply {
                    WorkflowTicketReadResult::List(page) => TicketResultData::List(page.clone()),
                    WorkflowTicketReadResult::Read(detail) => {
                        TicketResultData::Read(detail.clone())
                    }
                    WorkflowTicketReadResult::History(page) => {
                        TicketResultData::History(page.clone())
                    }
                };
                garcon_script::ticket_result_data(&data).map_err(|_| {
                    Rejection::observation("Could not project the ticket query result.")
                })?
            }
            WorkflowWorkspaceResult::TicketWrite { receipt } => {
                reject_checkpoint("A ticket receipt cannot carry a checkpoint.")?;
                garcon_script::ticket_mutation_data(receipt).map_err(|_| {
                    Rejection::observation("Could not project the ticket mutation receipt.")
                })?
            }
            WorkflowWorkspaceResult::SchedulePrompt { outcome, .. } => {
                let WorkflowScheduleOutcome::Scheduled { receipt } = outcome else {
                    return Err(Rejection::observation(
                        "A known schedule result needs a receipt.",
                    ));
                };
                reject_checkpoint("A schedule receipt cannot carry a checkpoint.")?;
                json!({
                    "schedule_id": receipt.schedule_id,
                    "next_run_at": receipt.next_run_at,
                    "busy": receipt.busy
                })
            }
            WorkflowWorkspaceResult::CaptureCheckpoint {
                chat_id,
                checkpoint_id,
            } => {
                let origin = match (&self.domain, &entry.checkpoint) {
                    (Domain::Simulation, None) => CheckpointOrigin::Simulated,
                    (Domain::Live { run_id, .. }, Some(reference))
                        if reference == checkpoint_id =>
                    {
                        CheckpointOrigin::Live {
                            run_id: run_id.clone(),
                            reference: reference.clone(),
                        }
                    }
                    _ => {
                        return Err(Rejection::observation(
                            "The workspace checkpoint has no matching capture.",
                        ));
                    }
                };
                return self.complete_with_checkpoint(
                    index,
                    entry.attempt,
                    json!({"chat_id": chat_id}),
                    WORKFLOW_CAPTURE_CHECKPOINT_ACTION_ID.into(),
                    origin,
                );
            }
        };
        self.complete_host_operation(index, entry.attempt, value)
    }
}

fn invalid_read() -> Rejection {
    Rejection::observation("The workspace read cannot be represented as workflow data.")
}

fn workspace_list_value(items: &[WorkflowChatSummary], page: &WorkflowPage) -> Value {
    let items: Vec<_> = items
        .iter()
        .map(|item| {
            let mut value = json!({
                "chat_id": item.chat_id,
                "executor_id": item.executor_id,
                "title": item.title,
                "agent_id": item.agent_id,
            });
            if let Some(phase) = item.processing_phase {
                value["processing_phase"] = json!(phase);
            }
            value
        })
        .collect();
    let mut pagination = json!({
        "offset": page.offset,
        "limit": page.limit,
        "total": page.total,
        "has_more": page.has_more,
    });
    if let Some(next) = page.next_offset {
        pagination["next_offset"] = json!(next);
    }
    json!({ "items": items, "page": pagination })
}
