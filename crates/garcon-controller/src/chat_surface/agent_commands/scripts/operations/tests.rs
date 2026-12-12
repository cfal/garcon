use garcon_contract::{
    chat_modes::PermissionMode,
    script::{ScriptResumeAgent, ScriptStopAgent},
    script_permissions::{
        DecideScriptApprovalRequest, EffectiveScriptRule, ScriptApprovalDecision,
        ScriptPermissionValue, ScriptTurnProfile,
    },
    start_selection::ResolvedModelSelection,
};
use garcon_js::clock::ManualClock;
use garcon_ledger::store::{TranscriptLedgerStore, TranscriptLedgerStoreOptions};
use tokio_util::sync::CancellationToken;

use crate::script_permissions::broker::{CurrentScriptPolicy, ScriptPolicyStamp};

use super::*;

fn id(value: &str) -> ChatId {
    ChatId::parse_str(value).unwrap()
}

fn target(chat_id: ChatId) -> MessageTarget {
    let root = tempfile::tempdir().unwrap();
    let store = TranscriptLedgerStore::new_managed(
        root.path().to_str().unwrap(),
        TranscriptLedgerStoreOptions::default(),
    )
    .unwrap();
    MessageTarget {
        ledger_key: store.register_chat_key(&chat_id).unwrap(),
        chat_id,
        ownership_epoch: "synthetic-owner".into(),
        settings_revision: 3,
        executor_id: "synthetic-executor".into(),
        worker_instance_id: "synthetic-worker".into(),
        view_id: "ba9c9a10-9980-4cf4-8b20-73ad2f7a100a".into(),
        project: "/synthetic".into(),
        agent_id: "synthetic-agent".into(),
        route: ResolvedModelSelection {
            model: "synthetic-model".into(),
            api_provider_id: None,
            model_endpoint_id: None,
            model_protocol: None,
        },
        permission_mode: PermissionMode::Default,
    }
}

#[test]
fn policy_errors_identify_the_denied_operation() {
    let chat_id = id("1796000000000002");
    let calls = [
        (
            ScriptCall::ResumeAgent(ScriptResumeAgent {
                chat_id: chat_id.clone(),
                prompt: "Continue the synthetic task".into(),
                notify: false,
                reference: None,
            }),
            "resume_agent",
        ),
        (
            ScriptCall::StopAgent(ScriptStopAgent {
                chat_id,
                remove: true,
            }),
            "stop_agent",
        ),
    ];
    for (call, function) in calls {
        let error = policy_error(3, function_name(&call), ScriptPolicyError::UserDenied);
        assert_eq!(error.code, "USER_DENIED");
        assert_eq!(error.function.as_deref(), Some(function));
        assert_eq!(error.call_index, Some(3));
    }
}

#[tokio::test]
async fn send_session_grant_covers_only_the_same_message_and_target() {
    let sender = id("1796000000000001");
    let recipient = id("1796000000000002");
    let target = target(recipient.clone());
    let mut message = ScriptSendMessage {
        recipients: vec![recipient],
        body: "Synthetic message".into(),
        hide_sender: false,
    };
    let stamp = ScriptPolicyStamp {
        workspace_generation: "workspace-1".into(),
        executor_generation: "executor-1".into(),
        chat_generation: 1,
    };
    let broker = ScriptApprovalBroker::new(
        Rc::new({
            let stamp = stamp.clone();
            move |_| {
                Some(CurrentScriptPolicy {
                    stamp: stamp.clone(),
                    effective: [(
                        ScriptPermissionKey::SendMessage,
                        EffectiveScriptRule {
                            value: ScriptPermissionValue::Ask,
                            global_value: ScriptPermissionValue::Ask,
                            constraint: None,
                        },
                    )]
                    .into_iter()
                    .collect(),
                })
            }
        }),
        Rc::new(|_| {}),
        Rc::new(ManualClock::new(300_000)),
    );
    let mut origin = ScriptOrigin {
        chat_id: sender.clone(),
        transcript_view_id: "view-1".into(),
        agent_ownership_epoch: "owner-1".into(),
        executor_id: "executor-1".into(),
        turn_id: "turn-1".into(),
        profile: ScriptTurnProfile::Interactive,
        legacy: false,
    };
    let signal = CancellationToken::new();
    let policy = broker.snapshot(&origin).unwrap();
    let operation =
        message_operation(1, 0, &sender, &message, std::slice::from_ref(&target)).unwrap();
    let mut pending = Box::pin(broker.authorize(
        &policy,
        operation.clone(),
        Instant::now() + std::time::Duration::from_secs(30),
        &signal,
    ));
    assert!(futures::poll!(&mut pending).is_pending());
    let approval = broker.views(&origin, &stamp).0.unwrap();
    assert!(approval.allows_session);
    broker
        .decide(DecideScriptApprovalRequest {
            chat_id: sender.clone(),
            approval_id: approval.approval_id,
            decision: ScriptApprovalDecision::AllowSession,
        })
        .unwrap();
    assert!(broker.recheck(pending.await.unwrap(), &operation).is_ok());

    origin.turn_id = "turn-2".into();
    let policy = broker.snapshot(&origin).unwrap();
    let next = |message: &ScriptSendMessage, target: &MessageTarget| {
        message_operation(2, 1, &sender, message, std::slice::from_ref(target)).unwrap()
    };
    assert!(
        broker
            .authorize(&policy, next(&message, &target), Instant::now(), &signal)
            .await
            .is_ok()
    );
    let mut changed_target = target.clone();
    changed_target.settings_revision += 1;
    let mut changed_presentation = message.clone();
    changed_presentation.hide_sender = true;
    let original_target_changed = next(&message, &changed_target);
    let visibility_changed = next(&changed_presentation, &target);
    message.body = "Different synthetic message".into();
    for changed in [
        original_target_changed,
        visibility_changed,
        next(&message, &target),
    ] {
        assert!(matches!(
            broker
                .authorize(&policy, changed, Instant::now(), &signal)
                .await,
            Err(ScriptPolicyError::ApprovalExpired)
        ));
    }
    origin.profile = ScriptTurnProfile::Unattended;
    let policy = broker.snapshot(&origin).unwrap();
    assert!(matches!(
        broker
            .authorize(&policy, operation, Instant::now(), &signal)
            .await,
        Err(ScriptPolicyError::PermissionDenied)
    ));
}
