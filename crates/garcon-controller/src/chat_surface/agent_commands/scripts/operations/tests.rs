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
        thinking_mode: garcon_contract::chat_modes::ThinkingMode::None,
    }
}

#[test]
fn policy_errors_identify_the_denied_operation() {
    let chat_id = id("1796000000000002");
    let calls = [
        (
            ScriptCall::ResumeChildChat(ScriptResumeChat {
                settings: Default::default(),
                style: Default::default(),
                allow_steer: false,
                chat_id: chat_id.clone(),
                prompt: "Continue the synthetic task".into(),
            }),
            "resume_child_chat",
        ),
        (
            ScriptCall::StopChildChat(ScriptChildTarget {
                chat_id: chat_id.clone(),
            }),
            "stop_child_chat",
        ),
        (
            ScriptCall::ArchiveChildChat(ScriptChildTarget {
                chat_id: chat_id.clone(),
            }),
            "archive_child_chat",
        ),
        (
            ScriptCall::DeleteChildChat(ScriptChildTarget { chat_id }),
            "delete_child_chat",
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
fn selection_refusals_name_only_caller_actionable_reasons() {
    use StartSelectionErrorCode as Failure;
    for (failure, reason) in [
        (Failure::UnknownAgent, "agent"),
        (Failure::UnknownModel, "model"),
        (Failure::UnknownProvider, "provider"),
        (Failure::ProviderNotSupported, "provider"),
        (Failure::UnknownEndpoint, "endpoint"),
        (Failure::IncompatibleEndpoint, "endpoint"),
        (Failure::UnsupportedReasoningEffort, "reasoning_effort"),
        (Failure::UnsupportedPermissionMode, "permission_mode"),
        (Failure::AmbiguousProvider, "ambiguous"),
        (Failure::AmbiguousModel, "ambiguous"),
    ] {
        let error = selection_error(2, "start_chat", "START_REFUSED", failure, "generic");
        assert_eq!(error.code, "START_REFUSED");
        assert_eq!(error.call_index, Some(2));
        assert_eq!(error.function.as_deref(), Some("start_chat"));
        assert!(error.message.contains(reason), "{failure:?}: {error:?}");
        assert_ne!(error.message, "generic");
    }
    for failure in [Failure::UnknownAgent, Failure::UnsupportedReasoningEffort] {
        let error = selection_error(2, "start_chat", "START_REFUSED", failure, "generic");
        assert!(error.message.contains("list_agents(executor_id=…)"));
        assert!(!error.message.contains("list_models"));
    }
    for failure in [
        Failure::UnknownModel,
        Failure::UnknownProvider,
        Failure::ProviderNotSupported,
        Failure::UnknownEndpoint,
        Failure::IncompatibleEndpoint,
    ] {
        let error = selection_error(2, "start_chat", "START_REFUSED", failure, "generic");
        assert!(
            error
                .message
                .contains("list_models(agent_id, executor_id=…)")
        );
    }
    for failure in [Failure::InvalidCatalog, Failure::PermissionOverrideRequired] {
        assert_eq!(
            selection_error(2, "start_chat", "START_REFUSED", failure, "generic").message,
            "generic"
        );
    }
}

#[test]
fn preflight_reports_exact_denial_causes() {
    use ScriptPermissionKey as Key;
    use ScriptPermissionValue::{Allow, Ask, Deny};
    use garcon_contract::script_permissions::ScriptRuleConstraint as Constraint;
    let fixture = PolicyFixture::with_constraints(&[
        (Key::ReadChats, Deny, None),
        (Key::DeleteChildChat, Deny, Some(Constraint::TurnProfile)),
        (Key::SendMessage, Ask, None),
        (Key::RunChildChats, Allow, None),
    ]);
    let cause = |origin: &ScriptOrigin, rules: &[ScriptPermissionKey]| {
        preflight_policy(&fixture.broker, origin, rules)
            .unwrap_err()
            .denial_cause()
    };
    assert_eq!(
        cause(&fixture.origin, &[Key::ReadChats]),
        Some(DenialCause::Rule)
    );
    assert_eq!(
        cause(&fixture.origin, &[Key::DeleteChildChat]),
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
        cause(&emit_only, &[Key::RunChildChats]),
        Some(DenialCause::TurnProfile)
    );
}

#[test]
fn delete_can_be_requested_when_stop_is_denied() {
    use ScriptPermissionKey as Key;
    use ScriptPermissionValue::{Ask, Deny};
    let fixture = PolicyFixture::new(&[(Key::RunChildChats, Deny), (Key::DeleteChildChat, Ask)]);
    let check = |call: ScriptCall| {
        preflight_policy(
            &fixture.broker,
            &fixture.origin,
            call.function().permission().as_slice(),
        )
    };
    let target = || ScriptChildTarget {
        chat_id: id("1796000000000002"),
    };
    assert!(matches!(
        check(ScriptCall::StopChildChat(target())),
        Err(ScriptPolicyError::PermissionDenied(_))
    ));
    assert!(check(ScriptCall::DeleteChildChat(target())).is_ok());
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
        let effective = garcon_contract::script_permissions::EffectiveScriptPolicy {
            enabled: true,
            rules: rules
                .iter()
                .map(|&(key, value, constraint)| (key, EffectiveScriptRule { value, constraint }))
                .collect(),
        };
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
        (Key::RunChildChats, Allow),
        (Key::ForkChat, Deny),
        (Key::Schedules, Ask),
        (Key::DeleteChildChat, Deny),
        (Key::SendMessage, Deny),
        (Key::ReadTickets, Deny),
        (Key::WriteTickets, Deny),
    ]);
    let check = |fixture: &PolicyFixture, rules: &[ScriptPermissionKey]| {
        preflight_policy(&fixture.broker, &fixture.origin, rules)
    };
    assert!(check(&fixture, &[Key::RunChildChats]).is_ok());
    assert!(check(&fixture, &[Key::Schedules]).is_ok());
    for rules in [
        &[Key::RunChildChats, Key::ForkChat][..],
        &[Key::DeleteChildChat],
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
    assert!(check(&fixture, &[Key::RunChildChats]).is_ok());
    assert!(matches!(
        check(&fixture, &[Key::Schedules]),
        Err(ScriptPolicyError::PermissionDenied(_))
    ));
    fixture.origin.profile = ScriptTurnProfile::EmitOnly;
    assert!(matches!(
        check(&fixture, &[Key::RunChildChats]),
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
async fn standard_schedule_writes_share_one_ask_rule() {
    use ScriptPermissionKey::Schedules;
    use garcon_contract::{
        script::ScriptFunction as Call, script_permissions::ExecutorScriptRules,
    };
    use workspace::workspace_rules;
    let standard =
        ExecutorScriptRules::preset(garcon_contract::script_permissions::ScriptPreset::Standard);
    let rules = workspace_rules(Call::CreateSchedule);
    assert_eq!(rules, [Schedules]);
    assert_eq!(standard.limit.value(Schedules), ScriptPermissionValue::Ask);
    for legacy in [false, true] {
        let mut fixture = PolicyFixture::new(&[(Schedules, standard.limit.value(Schedules))]);
        fixture.origin.legacy = legacy;
        let policy = fixture.broker.snapshot(&fixture.origin).unwrap();
        let operation = ScriptOperation {
            request_ordinal: 1,
            call_index: 0,
            rules: rules.clone(),
            exact_digest: [1; 32],
            session_scope_digest: Some([2; 32]),
            presentation: ScriptApprovalPresentation {
                workflow: None,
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
            assert_eq!(workspace_rules(function), [Schedules]);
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
            workflow: None,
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
                    effective: garcon_contract::script_permissions::EffectiveScriptPolicy {
                        enabled: true,
                        rules: [(
                            ScriptPermissionKey::SendMessage,
                            EffectiveScriptRule {
                                value: ScriptPermissionValue::Ask,
                                constraint: None,
                            },
                        )]
                        .into_iter()
                        .collect(),
                    },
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
        ..Default::default()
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
        json!({"kind":"resume_chat","chat_id":target,"prompt":"Synthetic"}),
        json!({"kind":"stop_chat","chat_id":target}),
        json!({"kind":"watch_turns","turns":[
            {"chat_id":first,"turn_id":"first"},
            {"chat_id":target,"turn_id":"second"}
        ]}),
        json!({"kind":"get_child_turn","chat_id":target,"turn_id":"synthetic"}),
        json!({"kind":"archive_child_chat","chat_id":target}),
        json!({"kind":"resume_child_chat","chat_id":target,"prompt":"Synthetic"}),
        json!({"kind":"stop_child_chat","chat_id":target}),
        json!({"kind":"delete_child_chat","chat_id":target}),
        json!({"kind":"read_chat","chatId":target}),
        json!({"kind":"fork_chat","chat_id":target}),
        json!({"kind":"add_chat_row","chat_id":target,"body":"Synthetic"}),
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
        json!({"kind":"watch_child_turns","turns":[
            {"chat_id":first,"turn_id":"first"},
            {"chat_id":target,"turn_id":"second"}
        ]}),
        json!({"kind":"send_message","recipients":[target,first],"body":"Synthetic","hide_sender":false}),
        json!({"kind":"watch_child_turns","turns":[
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
    for kind in ["start_chat", "start_child_chat"] {
        for executor in [None, Some("origin"), Some("other")] {
            let call = serde_json::from_value(serde_json::json!({
                "kind":kind,"prompt":"Synthetic","executor_id":executor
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
}

mod permission_step_stop {
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeMap,
        error::Error,
        rc::Rc,
        time::Duration,
    };

    use async_trait::async_trait;
    use garcon_base::keyed_lock::KeyedLock;
    use garcon_chats::{
        agent_command_usage::ScriptUsage,
        agent_ownership_journal::{
            AgentOwnershipJournal, OwnershipAgent, OwnershipAgentDirectory,
            OwnershipJournalOptions, OwnershipLedger,
        },
        script_activities::ScriptActivityStore,
        script_invocations::{
            ScriptBudget, ScriptDisclosureGuard, ScriptHostOutcome, ScriptHostRequest,
            ScriptInvocation, ScriptInvocationOrigin, ScriptInvocationPorts, ScriptInvocations,
        },
        store::{ChatRegistry, ChatRegistryOptions, NewChatRegistryEntry},
    };
    use garcon_contract::{
        chat_id::ChatId,
        executors::LOCAL_EXECUTOR_ID,
        preambles::ChatPreambleSelection,
        script::{
            ScriptAddRowResult, ScriptCall, ScriptCallResult, ScriptReturn, ScriptStepReply,
            ScriptStepRequest, ScriptValue,
        },
        script_permissions::{
            DenialCause, ExecutorScriptRules, ScriptPermissions, ScriptPreset, ScriptRules,
            ScriptTurnProfile, resolve_script_policy,
        },
        script_result::{ScriptResultEnvelope, ScriptResultStatus},
    };
    use garcon_interface::resources::{AgentResourceScope, ExecutorCallOptions, ExecutorResult};
    use garcon_ledger::store::{InitializeViewInput, TranscriptLedgerStore};
    use garcon_stores::{preambles::store::PreambleStore, settings::SettingsStore};
    use tokio::{sync::Notify, task::LocalSet, time::timeout};
    use tokio_util::sync::CancellationToken;

    use crate::chat_surface::agent_commands::scripts::Scope;

    const CHAT: &str = "1700000000000001";
    const ROW_COUNT: u32 = 4;
    const COMPLETE: &str = "Synthetic batch complete";

    struct EmptyAgents;

    impl OwnershipAgentDirectory for EmptyAgents {
        fn get(&self, _: &str, _: Option<&str>) -> Option<OwnershipAgent> {
            None
        }
    }

    struct EmptyLedger;

    #[async_trait(?Send)]
    impl OwnershipLedger for EmptyLedger {
        async fn delete_chat(&self, _: &str) -> Result<(), Box<dyn Error>> {
            Ok(())
        }
    }

    struct ControlledPorts {
        scope: Rc<Scope>,
        rows: RefCell<Vec<String>>,
        results: RefCell<Vec<ScriptResultEnvelope>>,
        hold_second_step: Cell<bool>,
        held: Notify,
        gate: Notify,
    }

    #[async_trait(?Send)]
    impl ScriptInvocationPorts for ControlledPorts {
        fn is_current(&self, origin: &ScriptInvocationOrigin) -> bool {
            self.scope.is_current(origin)
        }

        fn allows_chat_id(&self, _: &ScriptInvocationOrigin) -> bool {
            false
        }

        fn allows_chat_data(&self, _: &ScriptInvocationOrigin) -> bool {
            false
        }

        async fn call(&self, request: ScriptHostRequest<'_>) -> ScriptHostOutcome {
            match &request.call {
                ScriptCall::AddRow(input) => {
                    self.rows.borrow_mut().push(input.body.clone());
                    let ordinal = self.rows.borrow().len() as u64;
                    ScriptHostOutcome {
                        answer: Ok(ScriptCallResult::AddRow(ScriptAddRowResult {
                            chat_id: request.invocation.origin.ledger_key.chat_id().to_owned(),
                            transcript_view_id: request.invocation.origin.view_id.to_string(),
                            ordinal,
                            duplicate: false,
                        })),
                        effect: None,
                        disclosure: None,
                        after_result: None,
                    }
                }
                _ => ScriptHostOutcome::disabled(),
            }
        }

        async fn legacy(
            &self,
            _: &ScriptInvocation,
            _: garcon_contract::garcon_commands::GarconEdgeCommand,
            _: &ScriptBudget,
            _: &CancellationToken,
        ) -> ExecutorResult<()> {
            Err("Unexpected legacy command in step test".into())
        }

        async fn step(
            &self,
            _: &ScriptInvocationOrigin,
            request: ScriptStepRequest,
            _: ExecutorCallOptions,
        ) -> ExecutorResult<ScriptStepReply> {
            let index = request.answers.len() as u32;
            if index == 1 && self.hold_second_step.replace(false) {
                self.held.notify_one();
                self.gate.notified().await;
            }
            if index < ROW_COUNT {
                let call: ScriptCall = serde_json::from_value(serde_json::json!({
                    "kind": "add_row",
                    "body": format!("Synthetic row {}", index + 1),
                }))
                .unwrap();
                Ok(ScriptStepReply::Need {
                    chat_data: None,
                    index,
                    call,
                })
            } else {
                Ok(ScriptStepReply::Done {
                    result: ScriptReturn::Value(ScriptValue::String(COMPLETE.to_owned())),
                    chat_data: None,
                })
            }
        }

        async fn finish(
            &self,
            _: &ScriptInvocation,
            result: ScriptResultEnvelope,
            _: Option<DenialCause>,
            _: Vec<ScriptDisclosureGuard>,
            _: &CancellationToken,
        ) -> ExecutorResult<()> {
            self.results.borrow_mut().push(result);
            Ok(())
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum PolicyChange {
        Keep,
        ChatOff,
        ChatCustom,
        ExecutorRules(ScriptPreset),
    }

    async fn run_case(change: PolicyChange) {
        let root = tempfile::tempdir().unwrap();
        let chats = ChatRegistry::open_with_options(root.path(), ChatRegistryOptions::default())
            .await
            .unwrap();
        let chat_id = ChatId::parse_str(CHAT).unwrap();
        let mut entry = NewChatRegistryEntry::new(
            chat_id.clone(),
            "synthetic-agent".to_owned(),
            "synthetic-model".to_owned(),
            "/synthetic".to_owned(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: Vec::new(),
            },
        );
        entry.entry.executor_id = garcon_js::OptionalNullable::some(LOCAL_EXECUTOR_ID.to_owned());
        assert!(chats.add_chat(entry).unwrap());
        chats.flush().await.unwrap();

        let settings = SettingsStore::open(root.path().to_str().unwrap(), Default::default())
            .await
            .unwrap();
        let store = Rc::new(
            TranscriptLedgerStore::new_managed(
                root.path().join("ledgers").to_str().unwrap(),
                Default::default(),
            )
            .unwrap(),
        );
        store
            .seed_view_for_test(
                &chat_id,
                InitializeViewInput {
                    view_id: Some(
                        garcon_ledger::contracts::transcript_view_id(
                            "00000000-0000-4000-8000-000000000001",
                        )
                        .unwrap(),
                    ),
                    content_start_ordinal: 1,
                    rows: &[],
                },
            )
            .await
            .unwrap();
        let ledger_key = store.capture_chat_key(CHAT).unwrap();
        let view_id = store.existing_current_view(CHAT).unwrap().unwrap().view_id;
        let ownership = AgentOwnershipJournal::open(
            root.path(),
            chats.clone(),
            Rc::new(EmptyAgents),
            Rc::new(EmptyLedger),
            Rc::new(|_| true),
            OwnershipJournalOptions::default(),
        )
        .await
        .unwrap();
        let preambles = PreambleStore::open(root.path()).await.unwrap();
        let (_executor_root, executors, _remote) =
            garcon_remote_client::executor_manager_fixture::fixture().await;
        let instance_id = executors.instance_id(LOCAL_EXECUTOR_ID).unwrap();
        let policy_revision = settings.script_authority_generation().unwrap();
        let scope = Rc::new(Scope {
            chat_lock: Rc::new(KeyedLock::new()),
            chats: chats.clone(),
            ownership,
            store,
            executors,
            settings: settings.clone(),
            preambles,
        });
        let entry_snapshot = chats.get_chat(CHAT).unwrap();
        let origin = ScriptInvocationOrigin {
            selection_revision: entry_snapshot.preamble_selection.revision,
            libraries: Some(Rc::default()),
            ledger_key,
            view_id,
            run_id: "synthetic-run".to_owned(),
            ownership_epoch: entry_snapshot.agent_ownership_epoch.clone(),
            scope: AgentResourceScope {
                executor_id: LOCAL_EXECUTOR_ID.to_owned(),
                instance_id,
                integration_id: entry_snapshot.agent_id.clone(),
            },
            lifetime: CancellationToken::new(),
            reply_chain: Rc::default(),
            managed: false,
            legacy: false,
            profile: ScriptTurnProfile::Interactive,
            policy_revision,
            permissions: chats.script_policy(CHAT).unwrap().script_permissions,
        };

        let ports = Rc::new(ControlledPorts {
            scope: scope.clone(),
            rows: RefCell::new(Vec::new()),
            results: RefCell::new(Vec::new()),
            hold_second_step: Cell::new(true),
            held: Notify::new(),
            gate: Notify::new(),
        });
        let activity_notify = Rc::new(Notify::new());
        let activities = ScriptActivityStore::new({
            let notify = activity_notify.clone();
            Rc::new(move |_: &ChatId| notify.notify_one())
        });
        let scripts = ScriptInvocations::with_usage_and_activities(
            ports.clone(),
            None,
            Rc::new(ScriptUsage::default()),
            activities.clone(),
        );
        assert!(scripts.enqueue(&origin, 1, "2026-01-01T00:00:00Z", Ok(COMPLETE)));
        timeout(Duration::from_secs(5), ports.held.notified())
            .await
            .expect("script reached the hold between first and second add_row");
        assert_eq!(
            ports.rows.borrow().as_slice(),
            ["Synthetic row 1".to_owned()]
        );
        assert!(ports.results.borrow().is_empty());

        let enabled_after_change = match change {
            PolicyChange::Keep => None,
            PolicyChange::ChatOff | PolicyChange::ChatCustom => {
                let next = match change {
                    PolicyChange::ChatOff => ScriptPermissions::OFF,
                    _ => ScriptPermissions::Custom(ScriptRules {
                        rules: BTreeMap::new(),
                    }),
                };
                let revision = chats.script_policy(CHAT).unwrap().revision;
                assert!(
                    chats
                        .set_chat_script_permissions(CHAT, revision, next)
                        .await
                        .unwrap()
                        .is_some()
                );
                chats.flush().await.unwrap();
                assert_ne!(
                    chats.script_policy(CHAT).unwrap().script_permissions,
                    origin.permissions
                );
                Some(!matches!(change, PolicyChange::ChatOff))
            }
            PolicyChange::ExecutorRules(preset) => {
                let mut next = settings.script_policy().unwrap();
                next.local_script = ExecutorScriptRules::preset(preset);
                settings.set_script_policy(next).await.unwrap();
                assert_eq!(
                    chats.script_policy(CHAT).unwrap().script_permissions,
                    origin.permissions
                );
                Some(preset != ScriptPreset::Off)
            }
        };
        if let Some(enabled) = enabled_after_change {
            let current = chats.script_policy(CHAT).unwrap();
            let effective = resolve_script_policy(
                &settings.script_policy().unwrap().local_script,
                &current.script_permissions,
                ScriptTurnProfile::Interactive,
            );
            assert_eq!(effective.enabled, enabled, "{change:?} Script enabled");
        }

        ports.gate.notify_one();
        timeout(Duration::from_secs(5), async {
            while activities.has_chat(CHAT) {
                activity_notify.notified().await;
            }
        })
        .await
        .expect("script invocation settled after gate release");

        if matches!(change, PolicyChange::Keep) {
            assert_eq!(ports.rows.borrow().len(), ROW_COUNT as usize);
            assert_eq!(ports.results.borrow().len(), 1);
            assert_eq!(ports.results.borrow()[0].status, ScriptResultStatus::Ok);
            assert!(matches!(
                &ports.results.borrow()[0].value,
                ScriptReturn::Value(value) if *value == ScriptValue::String(COMPLETE.to_owned())
            ));
        } else {
            assert_eq!(
                ports.rows.borrow().as_slice(),
                ["Synthetic row 1".to_owned()],
                "{change:?} stopped running rows"
            );
            assert!(
                ports.results.borrow().is_empty(),
                "{change:?} stopped script result"
            );
        }
        scripts.shutdown();
        scripts.drain().await;
    }

    #[tokio::test]
    async fn changing_chat_script_permissions_between_allowed_steps_stops_before_next_row() {
        LocalSet::new()
            .run_until(async {
                run_case(PolicyChange::ChatOff).await;
                run_case(PolicyChange::ChatCustom).await;
                run_case(PolicyChange::Keep).await;
            })
            .await;
    }

    #[tokio::test]
    async fn changing_executor_script_rules_between_allowed_steps_stops_before_next_row() {
        LocalSet::new()
            .run_until(async {
                run_case(PolicyChange::ExecutorRules(ScriptPreset::Off)).await;
                run_case(PolicyChange::ExecutorRules(ScriptPreset::Standard)).await;
            })
            .await;
    }
}

#[test]
fn executor_catalog_calls_check_named_executor_scope() {
    use garcon_contract::{script::ScriptFunction, script_permissions::ScriptPermissionKey as Key};
    assert_eq!(ScriptFunction::ListChats.permission(), Some(Key::ReadChats));
    assert_eq!(ScriptFunction::ListPreambles.permission(), None);
    assert_eq!(ScriptFunction::ListAgents.permission(), None);
    assert_eq!(ScriptFunction::ListModels.permission(), None);

    for call in [
        serde_json::json!({"kind":"list_agents"}),
        serde_json::json!({"kind":"list_models","agent_id":"claude"}),
    ] {
        for executor in [None, Some("origin"), Some("other")] {
            let mut with_executor = call.clone();
            if let Some(value) = executor {
                with_executor["executor_id"] = serde_json::json!(value);
            }
            let call: ScriptCall = serde_json::from_value(with_executor).unwrap();
            for scope in [
                ExecutorScope::ThisExecutor,
                ExecutorScope::Direct,
                ExecutorScope::AllExecutors,
            ] {
                assert_eq!(
                    Operations::call_in_scope(&call, scope, "origin", || None, |_| unreachable!()),
                    scope != ExecutorScope::ThisExecutor || executor != Some("other"),
                    "{call:?} {scope:?} {executor:?}"
                );
            }
        }
    }
    let preambles: ScriptCall =
        serde_json::from_value(serde_json::json!({"kind":"list_preambles"})).unwrap();
    for scope in [
        ExecutorScope::ThisExecutor,
        ExecutorScope::Direct,
        ExecutorScope::AllExecutors,
    ] {
        assert!(Operations::call_in_scope(
            &preambles,
            scope,
            "origin",
            || None,
            |_| unreachable!()
        ));
    }
}

#[test]
fn saved_modes_control_script_delivery_across_agents() {
    use PermissionMode::{AcceptEdits, BypassPermissions, Default, ManualBypass, Plan};
    let modes = [Plan, Default, AcceptEdits, ManualBypass, BypassPermissions];
    let mut caller = target(id("1796000000000001"));
    let mut recipient = target(id("1796000000000002"));
    recipient.agent_id = "other-agent".into();
    let resume = ScriptResumeChat {
        settings: std::default::Default::default(),
        style: std::default::Default::default(),
        allow_steer: true,
        chat_id: recipient.chat_id.clone(),
        prompt: "Review".into(),
    };
    let calls = [
        ScriptCall::ResumeChat(resume.clone()),
        ScriptCall::ResumeChildChat(resume),
        ScriptCall::SendMessage(ScriptSendMessage {
            recipients: vec![recipient.chat_id.clone()],
            body: "Review".into(),
            hide_sender: false,
        }),
    ];
    for (i, source) in modes.iter().enumerate() {
        caller.permission_mode = *source;
        for (j, destination) in modes.iter().enumerate() {
            recipient.permission_mode = *destination;
            for call in &calls {
                assert_eq!(
                    messaging::broader_chat(
                        call,
                        &caller.sender(),
                        std::slice::from_ref(&recipient)
                    ),
                    j > i,
                    "{call:?} from {source:?} to {destination:?}"
                );
            }
        }
    }
    let direct = garcon_contract::agents::DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID;
    caller.agent_id = direct.into();
    for call in &calls {
        assert!(messaging::broader_chat(
            call,
            &caller.sender(),
            std::slice::from_ref(&recipient)
        ));
    }
    recipient.agent_id = direct.into();
    caller.permission_mode = Plan;
    for call in &calls {
        assert!(!messaging::broader_chat(
            call,
            &caller.sender(),
            std::slice::from_ref(&recipient)
        ));
    }
}

#[test]
fn ordinary_send_rechecks_relative_permissions_after_a_sender_mode_change() {
    let mut caller = target(id("1796000000000001"));
    let recipient = target(id("1796000000000002"));
    let targets = std::slice::from_ref(&recipient);
    let original = caller.sender();
    caller.permission_mode = PermissionMode::AcceptEdits;
    assert!(
        caller
            .sender()
            .permits_send(&original, ScriptApprovalMode::Policy, targets)
    );
    caller.permission_mode = PermissionMode::Plan;
    assert!(
        !caller
            .sender()
            .permits_send(&original, ScriptApprovalMode::Policy, targets)
    );
}

#[test]
fn long_paths_leave_the_recipient_identity_visible_on_a_full_card() {
    let title = "界".repeat(80);
    let mut recipient = target(id("1796000000000001"));
    recipient.project = "x".repeat(500);
    for i in 0..MAX_GARCON_MESSAGE_RECIPIENTS {
        recipient.chat_id = id(&format!("17960000000001{i:02}"));
        let line = recipient
            .approval_destination(&format!("{title}omitted"), MAX_GARCON_MESSAGE_RECIPIENTS);
        assert!(line.starts_with(recipient.chat_id.as_str()));
        assert!(line.contains(&title));
        assert!(!line.contains("omitted"));
        for part in [
            "synthetic-agent",
            "default",
            "synthetic-executor",
            "synthetic-model",
            "preview truncated",
        ] {
            assert!(line.contains(part));
        }
        assert!(line.len() <= 512);
    }
}
