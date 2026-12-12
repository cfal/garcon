use garcon_contract::workflow_workspace::{
    MAX_WORKFLOW_CHAT_PAGE, MAX_WORKFLOW_WORKSPACE_RESULT_BYTES,
    WORKFLOW_CAPTURE_CHECKPOINT_ACTION_ID, WORKFLOW_LIST_CHATS_ACTION_ID, WorkflowWorkspaceCall,
    WorkflowWorkspaceResult,
};

use super::{
    errors::{FaultResult, invalid, limit_reached},
    identity::checkpoint_id,
    limits::MAX_NAME_BYTES,
    records::{Settlement, WorkspaceSettlementRequest},
};

pub(super) fn call(action_id: &str, encoded: &str) -> FaultResult<WorkflowWorkspaceCall> {
    let call = garcon_js::json::from_str(encoded)
        .map_err(|_| invalid("A workspace operation requires a supported typed call."))?;
    let valid = match &call {
        WorkflowWorkspaceCall::ListChats { limit, filter, .. } => {
            action_id == WORKFLOW_LIST_CHATS_ACTION_ID
                && (1..=MAX_WORKFLOW_CHAT_PAGE).contains(limit)
                && filter
                    .as_ref()
                    .is_none_or(|filter| filter.len() <= MAX_NAME_BYTES)
        }
        WorkflowWorkspaceCall::CaptureCheckpoint { .. } => {
            action_id == WORKFLOW_CAPTURE_CHECKPOINT_ACTION_ID
        }
    };
    if !valid {
        return Err(invalid(
            "The workspace call does not match the operation name or limits.",
        ));
    }
    Ok(call)
}

pub(super) fn settlement(
    call: &WorkflowWorkspaceCall,
    request: &WorkspaceSettlementRequest,
) -> FaultResult<Settlement> {
    if !call.accepts(&request.result) {
        return Err(invalid(
            "The workspace result does not match its committed call.",
        ));
    }
    match (&request.result, &request.checkpoint) {
        (WorkflowWorkspaceResult::ListChats { .. }, None) => {}
        (
            WorkflowWorkspaceResult::CaptureCheckpoint {
                chat_id,
                checkpoint_id: id,
            },
            Some(capture),
        ) if capture.chat_id == chat_id.as_str()
            && capture.anchor_ordinal < capture.ordinal
            && *id == checkpoint_id(&request.operation_id, request.attempt) => {}
        _ => {
            return Err(invalid(
                "A captured workspace checkpoint must match the exact journaled call and attempt.",
            ));
        }
    }
    if super::journal::encoded_len(&request.result)? > MAX_WORKFLOW_WORKSPACE_RESULT_BYTES {
        return Err(limit_reached(format!(
            "A workspace result is limited to {MAX_WORKFLOW_WORKSPACE_RESULT_BYTES} bytes."
        )));
    }
    Ok(Settlement::Succeeded {
        result: serde_json::to_value(&request.result)?,
        checkpoint: request.checkpoint.clone(),
    })
}
