use std::cell::Cell;

use garcon_contract::{
    chat_modes::PermissionMode,
    script::{ScriptChildTarget, ScriptResumeChat},
    script_permissions::{
        DecideScriptApprovalRequest, EffectiveScriptRule, ScriptApprovalDecision,
        ScriptPermissionValue, ScriptTurnProfile,
    },
    start_selection::ResolvedModelSelection,
    transcript_notice_details::InterAgentMessageFailureReason as DeliveryFailure,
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
            ScriptCall::ResumeChat(ScriptResumeChat {
                allow_steer: false,
                chat_id: chat_id.clone(),
                prompt: "Continue the synthetic task".into(),
                notify: false,
                reference: None,
            }),
            "resume_chat",
        ),
        (
            ScriptCall::StopChat(ScriptChildTarget {
                chat_id: chat_id.clone(),
            }),
            "stop_chat",
        ),
        (
            ScriptCall::DeleteChat(ScriptChildTarget { chat_id }),
            "delete_chat",
        ),
    ];
    for (call, function) in calls {
        let error = policy_error(3, function_name(&call), ScriptPolicyError::UserDenied);
        assert_eq!(error.code, "USER_DENIED");
        assert_eq!(error.function.as_deref(), Some(function));
        assert_eq!(error.call_index, Some(3));
    }
}

#[test]
fn preflight_reports_exact_denial_causes() {
    use ScriptPermissionKey as Key;
    use ScriptPermissionValue::{Allow, Ask, Deny};
    use garcon_contract::script_permissions::ScriptRuleConstraint as Constraint;
    let fixture = PolicyFixture::with_constraints(&[
        (Key::ReadChat, Deny, None),
        (Key::DeleteChat, Deny, Some(Constraint::TurnProfile)),
        (Key::SendMessage, Ask, None),
        (Key::StartChat, Allow, None),
    ]);
    let cause = |origin: &ScriptOrigin, rules: &[ScriptPermissionKey]| {
        preflight_policy(&fixture.broker, origin, rules)
            .unwrap_err()
            .denial_cause()
    };
    assert_eq!(
        cause(&fixture.origin, &[Key::ReadChat]),
        Some(DenialCause::Rule)
    );
    assert_eq!(
        cause(&fixture.origin, &[Key::DeleteChat]),
        Some(DenialCause::TurnProfile)
    );
    let mut unattended = fixture.origin.clone();
    unattended.profile = ScriptTurnProfile::Unattended;
    assert_eq!(
        cause(&unattended, &[Key::SendMessage]),
        Some(DenialCause::TurnProfile)
    );
    let mut emit_only = fixture.origin.clone();
    emit_only.profile = ScriptTurnProfile::EmitOnly;
    assert_eq!(
        cause(&emit_only, &[Key::StartChat]),
        Some(DenialCause::TurnProfile)
    );
}

#[test]
fn preflight_refuses_an_unattended_start_that_asks_for_its_target_change() {
    use ScriptPermissionKey as Key;
    use ScriptPermissionValue::{Allow, Ask};
    let mut fixture = PolicyFixture::new(&[(Key::StartChat, Allow), (Key::ChangeTarget, Ask)]);
    let rules = [Key::StartChat, Key::ChangeTarget];
    assert!(preflight_policy(&fixture.broker, &fixture.origin, &rules).is_ok());
    fixture.origin.profile = ScriptTurnProfile::Unattended;
    assert_eq!(
        preflight_policy(&fixture.broker, &fixture.origin, &rules),
        Err(ScriptPolicyError::PermissionDenied(Some(
            DenialCause::TurnProfile
        )))
    );
}

#[test]
fn delete_can_be_requested_when_stop_is_denied() {
    use ScriptPermissionKey as Key;
    use ScriptPermissionValue::{Ask, Deny};
    let fixture = PolicyFixture::new(&[(Key::StopChat, Deny), (Key::DeleteChat, Ask)]);
    let check = |call: ScriptCall| {
        preflight_policy(
            &fixture.broker,
            &fixture.origin,
            &[call.function().permission()],
        )
    };
    let target = || ScriptChildTarget {
        chat_id: id("1796000000000002"),
    };
    assert!(matches!(
        check(ScriptCall::StopChat(target())),
        Err(ScriptPolicyError::PermissionDenied(_))
    ));
    assert!(check(ScriptCall::DeleteChat(target())).is_ok());
}

struct PolicyFixture {
    broker: ScriptApprovalBroker,
    origin: ScriptOrigin,
    stamp: ScriptPolicyStamp,
    notices: Rc<Cell<u32>>,
}

impl PolicyFixture {
    fn new(rules: &[(ScriptPermissionKey, ScriptPermissionValue)]) -> Self {
        let constrained: Vec<_> = rules
            .iter()
            .map(|&(key, value)| (key, value, None))
            .collect();
        Self::with_constraints(&constrained)
    }

    fn with_constraints(
        rules: &[(
            ScriptPermissionKey,
            ScriptPermissionValue,
            Option<garcon_contract::script_permissions::ScriptRuleConstraint>,
        )],
    ) -> Self {
        let stamp = ScriptPolicyStamp {
            workspace_generation: "workspace-1".into(),
            executor_generation: "executor-1".into(),
            chat_generation: 1,
        };
        let effective: garcon_contract::script_permissions::EffectiveScriptPolicy = rules
            .iter()
            .map(|&(key, value, constraint)| (key, EffectiveScriptRule { value, constraint }))
            .collect();
        let notices = Rc::new(Cell::new(0));
        let broker = ScriptApprovalBroker::with_activities(
            Rc::new({
                let stamp = stamp.clone();
                move |_| {
                    Some(CurrentScriptPolicy {
                        stamp: stamp.clone(),
                        effective: effective.clone(),
                    })
                }
            }),
            Rc::new({
                let notices = notices.clone();
                move |_| notices.set(notices.get() + 1)
            }),
            Rc::new(ManualClock::new(300_000)),
            garcon_chats::script_activities::ScriptActivityStore::no_notify(),
        );
        Self {
            broker,
            origin: ScriptOrigin {
                chat_id: id("1796000000000001"),
                transcript_view_id: "view-1".into(),
                agent_ownership_epoch: "owner-1".into(),
                executor_id: "executor-1".into(),
                turn_id: "turn-1".into(),
                profile: ScriptTurnProfile::Interactive,
                legacy: false,
            },
            stamp,
            notices,
        }
    }
}

#[test]
fn preflight_checks_all_known_rules_without_opening_an_approval() {
    use ScriptPermissionKey as Key;
    use ScriptPermissionValue::{Allow, Ask, Deny};
    let mut fixture = PolicyFixture::new(&[
        (Key::StartChat, Allow),
        (Key::CopyHistory, Deny),
        (Key::ChangeTarget, Deny),
        (Key::ResumeChat, Allow),
        (Key::StopChat, Ask),
        (Key::DeleteChat, Deny),
        (Key::SendMessage, Deny),
        (Key::ReadTickets, Deny),
        (Key::WriteTickets, Deny),
    ]);
    let check = |fixture: &PolicyFixture, rules: &[ScriptPermissionKey]| {
        preflight_policy(&fixture.broker, &fixture.origin, rules)
    };
    assert!(check(&fixture, &[Key::StartChat]).is_ok());
    assert!(check(&fixture, &[Key::StopChat]).is_ok());
    for rules in [
        &[Key::StartChat, Key::CopyHistory][..],
        &[Key::StartChat, Key::ChangeTarget],
        &[Key::ResumeChat, Key::ChangeTarget],
        &[Key::DeleteChat],
        &[Key::SendMessage],
        &[Key::ReadTickets],
        &[Key::WriteTickets],
    ] {
        assert!(matches!(
            check(&fixture, rules),
            Err(ScriptPolicyError::PermissionDenied(_))
        ));
    }
    fixture.origin.profile = ScriptTurnProfile::Unattended;
    assert!(check(&fixture, &[Key::StartChat]).is_ok());
    assert!(matches!(
        check(&fixture, &[Key::StopChat]),
        Err(ScriptPolicyError::PermissionDenied(_))
    ));
    fixture.origin.profile = ScriptTurnProfile::EmitOnly;
    assert!(matches!(
        check(&fixture, &[Key::StartChat]),
        Err(ScriptPolicyError::PermissionDenied(_))
    ));
    assert_eq!(fixture.notices.get(), 0);
    assert!(
        fixture
            .broker
            .views(&fixture.origin, &fixture.stamp)
            .0
            .is_none()
    );
}

#[tokio::test]
async fn standard_schedule_creation_asks_once_without_granting_management() {
    use ScriptPermissionKey::{ManageSchedules, Schedule};
    use garcon_contract::{
        script::ScriptFunction as Call, script_permissions::ExecutorScriptRules,
    };
    use workspace::workspace_rules;
    let standard = ExecutorScriptRules::standard();
    let rules = workspace_rules(Call::CreateSchedule);
    assert_eq!(rules, [Schedule]);
    assert_eq!(standard.rules[&Schedule], ScriptPermissionValue::Ask);
    assert_eq!(
        standard.rules[&ManageSchedules],
        ScriptPermissionValue::Deny
    );
    for legacy in [false, true] {
        let mut fixture = PolicyFixture::new(&[
            (Schedule, standard.rules[&Schedule]),
            (ManageSchedules, standard.rules[&ManageSchedules]),
        ]);
        fixture.origin.legacy = legacy;
        let policy = fixture.broker.snapshot(&fixture.origin).unwrap();
        let operation = ScriptOperation {
            request_ordinal: 1,
            call_index: 0,
            rules: rules.clone(),
            exact_digest: [1; 32],
            session_scope_digest: Some([2; 32]),
            presentation: ScriptApprovalPresentation {
                summary: "Schedule a prompt in this chat".into(),
                details: vec![],
            },
        };
        let signal = CancellationToken::new();
        let mut pending = Box::pin(fixture.broker.authorize(
            &policy,
            operation.clone(),
            Instant::now() + std::time::Duration::from_secs(30),
            &signal,
        ));
        assert!(futures::poll!(&mut pending).is_pending());
        let card = fixture
            .broker
            .views(&fixture.origin, &fixture.stamp)
            .0
            .unwrap();
        fixture
            .broker
            .decide(DecideScriptApprovalRequest {
                chat_id: fixture.origin.chat_id.clone(),
                approval_id: card.approval_id,
                decision: ScriptApprovalDecision::AllowOnce,
            })
            .unwrap();
        let permit = pending.await.unwrap();
        fixture.broker.recheck(permit, &operation).unwrap();
        let (pending, grants) = fixture.broker.views(&fixture.origin, &fixture.stamp);
        assert!(pending.is_none() && grants.is_empty());
        for function in [
            Call::UpdateSchedule,
            Call::EnableSchedule,
            Call::DisableSchedule,
            Call::DeleteSchedule,
        ] {
            assert!(matches!(
                preflight_policy(&fixture.broker, &fixture.origin, &workspace_rules(function)),
                Err(ScriptPolicyError::PermissionDenied(_))
            ));
        }
        assert_eq!(fixture.notices.get(), 2);
    }
}

#[tokio::test]
async fn prior_disclosure_revoked_during_ask_cannot_admit_or_grant_the_next_call() {
    let fixture =
        PolicyFixture::new(&[(ScriptPermissionKey::SendMessage, ScriptPermissionValue::Ask)]);
    let signal = CancellationToken::new();
    let current = Cell::new(true);
    let prior = || current.get();
    let operation = ScriptOperation {
        request_ordinal: 1,
        call_index: 1,
        rules: vec![ScriptPermissionKey::SendMessage],
        exact_digest: [1; 32],
        session_scope_digest: Some([2; 32]),
        presentation: ScriptApprovalPresentation {
            summary: "Send a synthetic update".into(),
            details: vec![],
        },
    };
    let policy = fixture.broker.snapshot(&fixture.origin).unwrap();
    let authorize = || {
        fixture.broker.authorize(
            &policy,
            operation.clone(),
            Instant::now() + std::time::Duration::from_secs(30),
            &signal,
        )
    };
    let mut pending = Box::pin(authorize_with_prior_disclosure(&prior, authorize()));
    assert!(futures::poll!(&mut pending).is_pending());
    let card = fixture
        .broker
        .views(&fixture.origin, &fixture.stamp)
        .0
        .unwrap();
    assert!(card.allows_session);
    current.set(false);
    fixture
        .broker
        .decide(DecideScriptApprovalRequest {
            chat_id: fixture.origin.chat_id.clone(),
            approval_id: card.approval_id,
            decision: ScriptApprovalDecision::AllowSession,
        })
        .unwrap();
    assert!(matches!(pending.await, Err(ScriptPolicyError::Stale)));
    let notices = fixture.notices.get();
    assert!(matches!(
        authorize_with_prior_disclosure(&prior, authorize()).await,
        Err(ScriptPolicyError::Stale)
    ));
    assert_eq!(fixture.notices.get(), notices);
    let (card, grants) = fixture.broker.views(&fixture.origin, &fixture.stamp);
    assert!(card.is_none() && grants.is_empty());
}

#[test]
fn message_receipts_preserve_recipient_order_and_unknown_outranks_partial() {
    use ScriptMessageEffectStatus as Status;
    let a = id("1796000000000001");
    let b = id("1796000000000002");
    let c = id("1796000000000003");
    let definite = [
        InterAgentMessageResult::Delivered { chat_id: a.clone() },
        InterAgentMessageResult::Failed {
            chat_id: b.clone(),
            reason: DeliveryFailure::ProviderRejected,
        },
    ];
    assert_eq!(message_certainty(&definite), ScriptEffectStatus::Partial);
    let uncertain = [
        InterAgentMessageResult::Queued { chat_id: a.clone() },
        InterAgentMessageResult::Failed {
            chat_id: b.clone(),
            reason: DeliveryFailure::DeliveryUnknown,
        },
        InterAgentMessageResult::Failed {
            chat_id: c.clone(),
            reason: DeliveryFailure::NotAttempted,
        },
    ];
    assert_eq!(message_certainty(&uncertain), ScriptEffectStatus::Unknown);
    let effects = uncertain
        .into_iter()
        .map(ScriptMessageEffect::from)
        .collect::<Vec<_>>();
    assert_eq!(
        effects
            .iter()
            .map(|effect| (&effect.chat_id, effect.status, effect.reason.as_deref()))
            .collect::<Vec<_>>(),
        [
            (&a, Status::Queued, None),
            (&b, Status::Unknown, Some("delivery-unknown")),
            (&c, Status::Rejected, Some("not-attempted")),
        ]
    );
}

#[test]
fn message_approval_fits_all_recipients_and_binds_hidden_target_details() {
    let sender = id("1796000000000001");
    let mut targets: Vec<_> = (0..MAX_GARCON_MESSAGE_RECIPIENTS)
        .map(|i| {
            let mut recipient = target(id(&format!("17960000000001{i:02}")));
            recipient.project = "界".repeat(1_000);
            recipient
        })
        .collect();
    let message = ScriptSendMessage {
        recipients: targets
            .iter()
            .map(|target| target.chat_id.clone())
            .collect(),
        body: "界".repeat(GARCON_MESSAGE_BODY_MAX_BYTES / 3),
        hide_sender: false,
    };
    let operation = message_operation(1, 0, &sender, &message, &targets).unwrap();
    let presentation = &operation.presentation;
    assert_eq!(presentation.details.len(), targets.len() + 2);
    assert!(
        presentation.summary.len() + presentation.details.iter().map(String::len).sum::<usize>()
            <= 12 * 1024
    );
    for (line, recipient) in presentation.details.iter().zip(&message.recipients) {
        assert!(line.starts_with(recipient.as_str()));
        assert!(line.contains("preview truncated"));
    }
    assert!(
        presentation
            .details
            .last()
            .unwrap()
            .contains("preview truncated")
    );
    targets[0].project.push('x');
    let changed = message_operation(1, 0, &sender, &message, &targets).unwrap();
    assert_eq!(operation.presentation, changed.presentation);
    assert_ne!(operation.exact_digest, changed.exact_digest);
}

#[tokio::test]
async fn send_session_grant_covers_only_the_same_message_and_target() {
    let sender = id("1796000000000001");
    let recipient = id("1796000000000002");
    let target = target(recipient.clone());
    let mut message = ScriptSendMessage {
        recipients: vec![recipient],
        body: "x".repeat(GARCON_MESSAGE_BODY_MAX_BYTES),
        hide_sender: false,
    };
    let stamp = ScriptPolicyStamp {
        workspace_generation: "workspace-1".into(),
        executor_generation: "executor-1".into(),
        chat_generation: 1,
    };
    let broker = ScriptApprovalBroker::with_activities(
        Rc::new({
            let stamp = stamp.clone();
            move |_| {
                Some(CurrentScriptPolicy {
                    stamp: stamp.clone(),
                    effective: [(
                        ScriptPermissionKey::SendMessage,
                        EffectiveScriptRule {
                            value: ScriptPermissionValue::Ask,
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
        garcon_chats::script_activities::ScriptActivityStore::no_notify(),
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
    message.body.pop();
    message.body.push('y');
    assert_eq!(operation.presentation, next(&message, &target).presentation);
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
        Err(ScriptPolicyError::PermissionDenied(_))
    ));
}

#[test]
fn parent_scope_denies_only_a_resolved_outside_target() {
    let call = ScriptCall::ReplyParent(garcon_contract::script::ScriptReplyParent {
        body: "Synthetic reply".into(),
    });
    let check = |scope, parent: Option<ChatId>, executor: Option<&str>| {
        Operations::call_in_scope(
            &call,
            scope,
            "origin",
            || parent,
            |_| executor.map(str::to_owned),
        )
    };
    let parent = || Some(id("1796000000000002"));
    assert!(check(ExecutorScope::ThisExecutor, None, Some("other")));
    assert!(check(ExecutorScope::ThisExecutor, parent(), None));
    assert!(check(ExecutorScope::ThisExecutor, parent(), Some("origin")));
    assert!(!check(ExecutorScope::ThisExecutor, parent(), Some("other")));
    assert!(check(ExecutorScope::Direct, parent(), Some("other")));
}

#[test]
fn script_scope_checks_every_chat_target_and_defers_unknown_chats() {
    use serde_json::json;

    let first = id("1796000000000001");
    let target = id("1796000000000002");
    let calls = [
        json!({"kind":"get_turn","chat_id":target,"turn_id":"synthetic"}),
        json!({"kind":"retire_child","chat_id":target}),
        json!({"kind":"resume_chat","chat_id":target,"prompt":"Synthetic","notify":false}),
        json!({"kind":"stop_chat","chat_id":target}),
        json!({"kind":"delete_chat","chat_id":target}),
        json!({"kind":"read_chat","chatId":target}),
        json!({"kind":"fork_chat","chat_id":target}),
        json!({"kind":"add_row","chat_id":target,"body":"Synthetic"}),
        json!({"kind":"chat_status","chat_id":target}),
        json!({"kind":"rename_chat","chat_id":target,"title":"Synthetic"}),
        json!({"kind":"archive_chat","chat_id":target}),
        json!({"kind":"unarchive_chat","chat_id":target}),
        json!({"kind":"pin_chat","chat_id":target}),
        json!({"kind":"unpin_chat","chat_id":target}),
        json!({"kind":"set_chat_tags","chat_id":target,"tags":["synthetic"]}),
        json!({"kind":"export_chat","chat_id":target}),
        json!({"kind":"export_handoff","chat_id":target}),
        json!({"kind":"send_message","recipients":[first,target],"body":"Synthetic","hide_sender":false}),
        json!({"kind":"watch_turns","turns":[
            {"chat_id":first,"turn_id":"first"},
            {"chat_id":target,"turn_id":"second"}
        ]}),
        json!({"kind":"send_message","recipients":[target,first],"body":"Synthetic","hide_sender":false}),
        json!({"kind":"watch_turns","turns":[
            {"chat_id":target,"turn_id":"second"},
            {"chat_id":first,"turn_id":"first"}
        ]}),
        json!({"kind":"reply_parent","body":"Synthetic"}),
    ];
    for input in calls {
        let call: ScriptCall = serde_json::from_value(input).unwrap();
        for scope in [
            ExecutorScope::ThisExecutor,
            ExecutorScope::Direct,
            ExecutorScope::AllExecutors,
        ] {
            for executor in [None, Some("origin"), Some("other")] {
                let allowed = Operations::call_in_scope(
                    &call,
                    scope,
                    "origin",
                    || Some(target.clone()),
                    |chat| {
                        if chat == &first {
                            return Some("origin".into());
                        }
                        assert_eq!(chat, &target);
                        executor.map(str::to_owned)
                    },
                );
                assert_eq!(
                    allowed,
                    scope != ExecutorScope::ThisExecutor || executor != Some("other"),
                    "{call:?} {scope:?} {executor:?}"
                );
            }
        }
    }
}

#[test]
fn start_chat_scope_checks_explicit_executor_and_accepts_default() {
    for executor in [None, Some("origin"), Some("other")] {
        let call = serde_json::from_value(serde_json::json!({
            "kind":"start_chat","prompt":"Synthetic","executor_id":executor
        }))
        .unwrap();
        for scope in [
            ExecutorScope::ThisExecutor,
            ExecutorScope::Direct,
            ExecutorScope::AllExecutors,
        ] {
            assert_eq!(
                Operations::call_in_scope(&call, scope, "origin", || None, |_| unreachable!()),
                scope != ExecutorScope::ThisExecutor || executor != Some("other"),
                "{scope:?} {executor:?}"
            );
        }
    }
}
