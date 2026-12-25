use std::cell::Cell;

use super::*;
use garcon_interface::domain_error::as_domain_error;

fn identity() -> WorkflowControlIdentity {
    WorkflowControlIdentity {
        run_id: "synthetic-run".into(),
        operation_id: "synthetic-operation".into(),
        attempt: 1,
        actor: WorkflowControlActor::ApprovedBy("account:synthetic-operator".into()),
    }
}

fn target() -> WorkflowControlTarget {
    WorkflowControlTarget {
        chat_id: ChatId::parse_str("1700000000000001").unwrap(),
        transcript_view_id: "synthetic-view".into(),
        agent_ownership_epoch: "synthetic-owner".into(),
        executor_id: "local".into(),
        executor_instance_id: "synthetic-instance".into(),
    }
}

#[test]
fn workflow_attempt_identity_is_deterministic_and_contributes_to_existing_command_receipt() {
    let identity = identity();
    let request_id = identity.request_id().unwrap();
    assert_eq!(request_id, identity.clone().request_id().unwrap());
    assert_ne!(
        request_id,
        WorkflowControlIdentity {
            attempt: 2,
            ..identity.clone()
        }
        .request_id()
        .unwrap()
    );
    let chat = WorkflowControlIdentity {
        actor: WorkflowControlActor::StartingChatId(ChatId::parse_str("1700000000000002").unwrap()),
        ..identity.clone()
    };
    assert_ne!(request_id, chat.request_id().unwrap());
    let encoded = serde_json::to_value(&chat).unwrap();
    assert_eq!(encoded["startingChatId"], "1700000000000002");
    assert!(encoded.get("approvedBy").is_none());
    let target = target();
    let input = resume_input(&target, "Synthetic prompt".into(), request_id);
    let payload = crate::agent_run_command_input::attributed_run_payload(
        &input,
        &input.client_message_id,
        Some((&identity, &target)),
    )
    .unwrap();
    let payload = payload.as_value();
    assert_eq!(payload["workflow"]["runId"], identity.run_id);
    assert_eq!(payload["workflow"]["operationId"], identity.operation_id);
    assert_eq!(payload["workflow"]["attempt"], 1.0);
    assert_eq!(
        payload["workflow"]["approvedBy"],
        "account:synthetic-operator"
    );
    assert_eq!(payload["command"], "Synthetic prompt");
    assert_eq!(
        payload["workflowTarget"]["executorInstanceId"],
        target.executor_instance_id
    );
    for key in [
        "model",
        "agentSettings",
        "permissionMode",
        "thinkingMode",
        "tagsToAdd",
        "parentChatId",
        "handoff",
    ] {
        assert!(payload.get(key).is_none(), "{key}");
    }
}

#[test]
fn a_chat_or_executor_is_not_a_workflow_approver() {
    for approved_by in [
        "chat:1700000000000001",
        "executor:synthetic",
        "account:",
        "account:   ",
        "account:synthetic\noperator",
        "",
    ] {
        let identity = WorkflowControlIdentity {
            actor: WorkflowControlActor::ApprovedBy(approved_by.into()),
            ..identity()
        };
        assert!(identity.request_id().is_err());
    }
}

#[test]
fn workflow_control_fence_refuses_deadline_stop_and_revocation() {
    let current = Rc::new(Cell::new(true));
    let cancellation = CancellationToken::new();
    let fence = WorkflowControlFence {
        deadline: 100.0,
        signal: cancellation.clone(),
        is_current: Rc::new({
            let current = current.clone();
            move || current.get()
        }),
    };
    let assert_refused = |now| {
        let error = fence.check(now).unwrap_err();
        assert_eq!(
            as_domain_error(error.as_ref()).unwrap().code,
            ErrorCode::WORKFLOW_CONFLICT
        );
    };
    assert!(fence.check(99.0).is_ok());
    assert_refused(100.0);
    assert_refused(f64::NAN);
    current.set(false);
    assert_refused(1.0);
    current.set(true);
    cancellation.cancel();
    assert_refused(1.0);
}
