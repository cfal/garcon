use std::cell::Cell;

use garcon_interface::domain_error::as_domain_error;
use garcon_js::clock::ManualClock;

use crate::{
    chat_command_settlement::ChatCommandSettlement,
    command_ledger::{CommandLedgerStatus, CommandTerminalStatus, LedgerAcceptInput},
    types::{AcceptedExecutionCommand, CommandSettlementPort},
};

use super::*;

fn identity() -> WorkflowControlIdentity {
    WorkflowControlIdentity {
        run_id: "synthetic-run".into(),
        operation_id: "synthetic-operation".into(),
        attempt: 1,
        approved_by: "account:synthetic-operator".into(),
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

#[tokio::test]
async fn accepted_resume_lookup_requires_scheduling_and_exact_attribution() {
    let ledger =
        Rc::new(CommandLedger::new(Default::default(), Rc::new(ManualClock::new(1))).unwrap());
    let workflow = identity();
    let target = target();
    let prompt = "Synthetic prompt";
    let request_id = workflow.request_id().unwrap();
    let input = resume_input(&target, prompt.into(), request_id.clone());
    let payload =
        attributed_run_payload(&input, &input.client_message_id, Some((&workflow, &target)))
            .unwrap();
    let command = AcceptedExecutionCommand {
        key: command_ledger_key("agent-run", &target.chat_id, &request_id),
        chat_id: target.chat_id.to_string(),
        client_request_id: request_id,
        turn_id: Some("synthetic-issued-turn".into()),
        entry_id: None,
    };
    ledger
        .accept(&LedgerAcceptInput {
            command_type: "agent-run".into(),
            chat_id: command.chat_id.clone(),
            client_request_id: command.client_request_id.clone(),
            payload,
            turn_id: command.turn_id.clone(),
            entry_id: None,
        })
        .await
        .unwrap();
    assert!(
        accepted_resume_turn(&ledger, &workflow, &target, prompt)
            .await
            .is_none()
    );
    let settlement = ChatCommandSettlement::new(ledger.clone());
    settlement
        .mark_scheduled(&command, command.turn_id.as_deref())
        .await
        .unwrap();
    assert_eq!(
        accepted_resume_turn(&ledger, &workflow, &target, prompt).await,
        Some(ManagedTurnKey {
            chat_id: target.chat_id.clone(),
            turn_id: "synthetic-issued-turn".into()
        }),
    );

    ledger
        .settle_terminal(&command.key, CommandTerminalStatus::Failed, [])
        .await
        .unwrap();
    let record = ledger.get_record(&command.key).await.unwrap();
    assert_eq!(record.status, CommandLedgerStatus::Failed);
    assert_eq!(record.payload.as_value(), &serde_json::json!({}));
    assert!(matches!(
        classify_dispatch_failure(
            Some(&record),
            "synthetic lost provider acknowledgement".into()
        ),
        ManagedDispatchError::Uncertain(_),
    ));
    assert_eq!(
        accepted_resume_turn(&ledger, &workflow, &target, prompt)
            .await
            .unwrap()
            .turn_id,
        "synthetic-issued-turn",
    );
    for changed in [
        WorkflowControlTarget {
            executor_instance_id: "replacement-worker".into(),
            ..target.clone()
        },
        WorkflowControlTarget {
            agent_ownership_epoch: "replacement-owner".into(),
            ..target.clone()
        },
        WorkflowControlTarget {
            transcript_view_id: "replacement-view".into(),
            ..target.clone()
        },
    ] {
        assert!(
            accepted_resume_turn(&ledger, &workflow, &changed, prompt)
                .await
                .is_none()
        );
    }
    assert!(
        accepted_resume_turn(&ledger, &workflow, &target, "Different prompt")
            .await
            .is_none()
    );
    let retry = WorkflowControlIdentity {
        attempt: 2,
        ..workflow.clone()
    };
    assert!(
        accepted_resume_turn(&ledger, &retry, &target, prompt)
            .await
            .is_none()
    );
    let restarted = CommandLedger::new(Default::default(), Rc::new(ManualClock::new(1))).unwrap();
    assert!(
        accepted_resume_turn(&restarted, &workflow, &target, prompt)
            .await
            .is_none()
    );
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
            approved_by: approved_by.into(),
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
