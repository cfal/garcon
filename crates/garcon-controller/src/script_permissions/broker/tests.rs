use std::{cell::Cell, task::Poll};

use garcon_contract::script_permissions::{
    EffectiveScriptRule, ScriptPermissionKey as Key, ScriptPermissionValue as Value,
};
use garcon_js::clock::ManualClock;

use super::*;

impl ScriptApprovalBroker {
    pub(crate) async fn authorize(
        &self,
        policy: &ScriptPolicySnapshot,
        operation: ScriptOperation,
        deadline: Instant,
        cancellation: &CancellationToken,
    ) -> Result<ScriptAuthorization, ScriptPolicyError> {
        self.authorize_with_mode(
            policy,
            operation,
            ScriptApprovalMode::Policy,
            deadline,
            cancellation,
        )
        .await
    }
}

struct Fixture {
    broker: ScriptApprovalBroker,
    origin: ScriptOrigin,
    stamp: Rc<Cell<u64>>,
    invalidations: Rc<Cell<usize>>,
}

impl Fixture {
    fn new() -> Self {
        Self::with_change_target(Value::Ask)
    }

    fn with_change_target(change_target: Value) -> Self {
        Self::with_rules(Value::Allow, change_target)
    }

    fn with_rules(start_chat: Value, change_target: Value) -> Self {
        let stamp = Rc::new(Cell::new(1));
        let invalidations = Rc::new(Cell::new(0));
        let broker = ScriptApprovalBroker::with_activities(
            Rc::new({
                let stamp = stamp.clone();
                move |_| {
                    Some(CurrentScriptPolicy {
                        stamp: ScriptPolicyStamp {
                            workspace_generation: stamp.get().to_string(),
                            executor_generation: "executor-a".into(),
                            chat_generation: 1,
                        },
                        effective: [
                            (Key::SendMessage, Value::Ask),
                            (Key::Schedule, Value::Ask),
                            (Key::StartChat, start_chat),
                            (Key::ResumeChat, Value::Allow),
                            (Key::ChangeTarget, change_target),
                            (Key::DeleteChat, Value::Ask),
                            (Key::ReadChat, Value::Deny),
                        ]
                        .into_iter()
                        .map(|(key, value)| {
                            (
                                key,
                                EffectiveScriptRule {
                                    value,
                                    constraint: None,
                                },
                            )
                        })
                        .collect(),
                    })
                }
            }),
            Rc::new({
                let invalidations = invalidations.clone();
                move |_| invalidations.set(invalidations.get() + 1)
            }),
            Rc::new(ManualClock::new(300_000)),
            garcon_chats::script_activities::ScriptActivityStore::no_notify(),
        );
        let origin = ScriptOrigin {
            chat_id: ChatId::parse_str("1700000000000000").unwrap(),
            transcript_view_id: "view-a".into(),
            agent_ownership_epoch: "owner-a".into(),
            executor_id: "executor-a".into(),
            turn_id: "turn-a".into(),
            profile: ScriptTurnProfile::Interactive,
            legacy: false,
        };
        Self {
            broker,
            origin,
            stamp,
            invalidations,
        }
    }

    fn operation(rule: Key) -> ScriptOperation {
        ScriptOperation {
            request_ordinal: 10,
            call_index: 0,
            rules: vec![rule],
            exact_digest: [1; 32],
            session_scope_digest: Some([2; 32]),
            presentation: ScriptApprovalPresentation {
                summary: "Synthetic proposal".into(),
                details: vec!["Target: synthetic fixture".into()],
            },
        }
    }

    fn pending(&self, stamp: &ScriptPolicyStamp) -> PendingScriptApproval {
        self.broker.views(&self.origin, stamp).0.unwrap()
    }

    fn decide(
        &self,
        approval: &PendingScriptApproval,
        decision: ScriptApprovalDecision,
    ) -> Result<(), ScriptPolicyError> {
        self.broker.decide(DecideScriptApprovalRequest {
            chat_id: self.origin.chat_id.clone(),
            approval_id: approval.approval_id.clone(),
            decision,
        })
    }
}

#[tokio::test]
async fn allow_once_requires_the_identical_resolved_call() {
    let f = Fixture::new();
    let policy = f.broker.snapshot(&f.origin).unwrap();
    let signal = CancellationToken::new();
    let operation = Fixture::operation(Key::SendMessage);
    let mut pending = Box::pin(f.broker.authorize(
        &policy,
        operation.clone(),
        Instant::now() + APPROVAL_WAIT,
        &signal,
    ));
    assert!(futures::poll!(&mut pending).is_pending());
    let approval = f.pending(&policy.stamp);
    assert_eq!(f.invalidations.get(), 1);
    f.decide(&approval, ScriptApprovalDecision::AllowOnce)
        .unwrap();
    assert_eq!(
        f.decide(&approval, ScriptApprovalDecision::AllowOnce),
        Err(ScriptPolicyError::Stale)
    );
    let permit = pending.await.unwrap();
    let mut drift = operation.clone();
    drift.exact_digest = [3; 32];
    assert!(matches!(
        f.broker.recheck(permit, &drift),
        Err(ScriptPolicyError::Stale)
    ));
    assert_eq!(f.invalidations.get(), 2);
    assert!(f.broker.views(&f.origin, &policy.stamp).0.is_none());
}

#[tokio::test]
async fn legacy_approvals_and_grants_are_visible_and_revocable_from_the_chat_editor() {
    let f = Fixture::new();
    let mut legacy = f.origin.clone();
    legacy.legacy = true;
    let mut editor = f.origin.clone();
    editor.turn_id.clear();
    let policy = f.broker.snapshot(&legacy).unwrap();
    let operation = Fixture::operation(Key::Schedule);
    let signal = CancellationToken::new();
    let mut pending = Box::pin(f.broker.authorize(
        &policy,
        operation.clone(),
        Instant::now() + APPROVAL_WAIT,
        &signal,
    ));
    assert!(futures::poll!(&mut pending).is_pending());
    let approval = f.broker.views(&editor, &policy.stamp).0.unwrap();
    assert!(approval.allows_session);
    let mut stale = editor.clone();
    stale.transcript_view_id = "view-replaced".into();
    assert!(f.broker.views(&stale, &policy.stamp).0.is_none());
    f.decide(&approval, ScriptApprovalDecision::AllowSession)
        .unwrap();
    let approved = pending.await.unwrap();
    let disclosure = f.broker.recheck(approved, &operation).unwrap();
    let (pending, grants) = f.broker.views(&editor, &policy.stamp);
    assert!(pending.is_none());
    let [grant] = grants.as_slice() else {
        panic!("Expected one visible legacy session grant");
    };
    assert!(f.broker.views(&stale, &policy.stamp).1.is_empty());
    let interactive = f.broker.snapshot(&f.origin).unwrap();
    assert_eq!(
        f.broker.matching_grant(&interactive, &operation).as_ref(),
        Some(&grant.grant_id)
    );
    for key in [Key::ReadSchedules, Key::ManageSchedules] {
        assert!(
            f.broker
                .matching_grant(&interactive, &Fixture::operation(key))
                .is_none()
        );
    }
    f.broker
        .revoke(RevokeScriptGrantRequest {
            chat_id: editor.chat_id.clone(),
            grant_id: grant.grant_id.clone(),
        })
        .unwrap();
    assert!(f.broker.views(&editor, &policy.stamp).1.is_empty());
    assert_eq!(
        f.broker.recheck_disclosure(&disclosure),
        Err(ScriptPolicyError::Stale)
    );

    let mut remove = Box::pin(f.broker.authorize(
        &policy,
        Fixture::operation(Key::DeleteChat),
        Instant::now() + APPROVAL_WAIT,
        &signal,
    ));
    assert!(futures::poll!(&mut remove).is_pending());
    let approval = f.broker.views(&editor, &policy.stamp).0.unwrap();
    assert!(!approval.allows_session);
    f.decide(&approval, ScriptApprovalDecision::Deny).unwrap();
    assert!(matches!(remove.await, Err(ScriptPolicyError::UserDenied)));
}

#[tokio::test]
async fn revocation_fences_admitted_disclosure_and_approval_cannot_survive_restart() {
    let f = Fixture::new();
    let policy = f.broker.snapshot(&f.origin).unwrap();
    let operation = Fixture::operation(Key::SendMessage);
    let signal = CancellationToken::new();
    let mut pending = Box::pin(f.broker.authorize(
        &policy,
        operation.clone(),
        Instant::now() + APPROVAL_WAIT,
        &signal,
    ));
    assert!(futures::poll!(&mut pending).is_pending());
    f.decide(
        &f.pending(&policy.stamp),
        ScriptApprovalDecision::AllowSession,
    )
    .unwrap();
    let approved = pending.await.unwrap();
    assert!(f.broker.views(&f.origin, &policy.stamp).1.is_empty());
    let permit = f.broker.recheck(approved, &operation).unwrap();
    let mut next_turn = f.origin.clone();
    next_turn.turn_id = "turn-b".into();
    let next_policy = f.broker.snapshot(&next_turn).unwrap();
    assert!(
        f.broker
            .authorize(&next_policy, operation, Instant::now(), &signal)
            .await
            .is_ok()
    );
    next_turn.profile = ScriptTurnProfile::Unattended;
    let unattended = f.broker.snapshot(&next_turn).unwrap();
    assert!(matches!(
        f.broker
            .authorize(
                &unattended,
                Fixture::operation(Key::SendMessage),
                Instant::now() + APPROVAL_WAIT,
                &signal
            )
            .await,
        Err(ScriptPolicyError::PermissionDenied(_))
    ));
    let grant = f.broker.views(&f.origin, &policy.stamp).1.pop().unwrap();
    f.broker
        .revoke(RevokeScriptGrantRequest {
            chat_id: f.origin.chat_id.clone(),
            grant_id: grant.grant_id,
        })
        .unwrap();
    assert_eq!(
        f.broker.recheck_disclosure(&permit),
        Err(ScriptPolicyError::Stale)
    );
    assert!(
        Fixture::new()
            .broker
            .views(&f.origin, &policy.stamp)
            .1
            .is_empty()
    );
}

#[tokio::test(start_paused = true)]
async fn deny_cancel_stale_and_expiry_are_distinct_and_never_leave_pending() {
    let f = Fixture::new();
    let policy = f.broker.snapshot(&f.origin).unwrap();
    let run = |signal| {
        f.broker.authorize(
            &policy,
            Fixture::operation(Key::DeleteChat),
            Instant::now() + APPROVAL_WAIT,
            signal,
        )
    };
    let denied = CancellationToken::new();
    let mut wait = Box::pin(run(&denied));
    assert!(futures::poll!(&mut wait).is_pending());
    let approval = f.pending(&policy.stamp);
    assert!(!approval.allows_session);
    assert_eq!(
        f.decide(&approval, ScriptApprovalDecision::AllowSession),
        Err(ScriptPolicyError::Stale)
    );
    f.decide(&approval, ScriptApprovalDecision::Deny).unwrap();
    assert!(matches!(wait.await, Err(ScriptPolicyError::UserDenied)));
    let cancelled = CancellationToken::new();
    let mut wait = Box::pin(run(&cancelled));
    assert!(futures::poll!(&mut wait).is_pending());
    cancelled.cancel();
    assert!(matches!(wait.await, Err(ScriptPolicyError::Stale)));
    let mut wait = Box::pin(run(&denied));
    assert!(futures::poll!(&mut wait).is_pending());
    f.stamp.set(2);
    f.broker.invalidate_stale();
    assert!(matches!(wait.await, Err(ScriptPolicyError::Stale)));
    let current = f.broker.snapshot(&f.origin).unwrap();
    let mut expires = Box::pin(f.broker.authorize(
        &current,
        Fixture::operation(Key::DeleteChat),
        Instant::now() + APPROVAL_WAIT,
        &denied,
    ));
    assert!(futures::poll!(&mut expires).is_pending());
    tokio::time::advance(APPROVAL_WAIT).await;
    let expired = expires.await;
    assert!(matches!(expired, Err(ScriptPolicyError::ApprovalExpired)));
    assert!(f.broker.views(&f.origin, &current.stamp).0.is_none());
    f.broker.seal();
    assert!(matches!(
        f.broker.snapshot(&f.origin),
        Err(ScriptPolicyError::Stale)
    ));
}

#[tokio::test]
async fn dropped_wait_is_removed_and_deny_precedes_any_ask() {
    let f = Fixture::new();
    let policy = f.broker.snapshot(&f.origin).unwrap();
    let signal = CancellationToken::new();
    let operation = Fixture::operation(Key::SendMessage);
    let mut wait = Box::pin(f.broker.authorize(
        &policy,
        operation.clone(),
        Instant::now() + APPROVAL_WAIT,
        &signal,
    ));
    assert!(futures::poll!(&mut wait).is_pending());
    drop(wait);
    let mut denied = operation;
    denied.rules.push(Key::ReadChat);
    assert!(matches!(
        f.broker
            .authorize(&policy, denied, Instant::now() + APPROVAL_WAIT, &signal)
            .await,
        Err(ScriptPolicyError::PermissionDenied(_))
    ));
    assert_eq!(f.invalidations.get(), 2);
}

#[tokio::test]
async fn a_second_call_for_the_same_chat_is_busy_without_displacing_its_card() {
    let f = Fixture::new();
    let policy = f.broker.snapshot(&f.origin).unwrap();
    let mut other_turn = f.origin.clone();
    other_turn.turn_id = "other-turn".into();
    let other = f.broker.snapshot(&other_turn).unwrap();
    let signal = CancellationToken::new();
    let deadline = Instant::now() + APPROVAL_WAIT;
    let mut first = Box::pin(f.broker.authorize(
        &policy,
        Fixture::operation(Key::SendMessage),
        deadline,
        &signal,
    ));
    assert!(futures::poll!(&mut first).is_pending());
    let approval = f.pending(&policy.stamp);
    let mut second =
        Box::pin(
            f.broker
                .authorize(&other, Fixture::operation(Key::Schedule), deadline, &signal),
        );
    assert!(matches!(
        futures::poll!(&mut second),
        Poll::Ready(Err(ScriptPolicyError::Busy))
    ));
    assert_eq!(f.pending(&policy.stamp).approval_id, approval.approval_id);
    assert_eq!(f.invalidations.get(), 1);
    f.decide(&approval, ScriptApprovalDecision::AllowOnce)
        .unwrap();
    assert!(matches!(futures::poll!(&mut first), Poll::Ready(Ok(_))));
    assert!(f.broker.views(&f.origin, &policy.stamp).0.is_none());
}

#[tokio::test]
async fn pending_cap_spans_distinct_chats_and_releases_capacity_on_drop() {
    let f = Fixture::new();
    let signal = CancellationToken::new();
    let deadline = Instant::now() + APPROVAL_WAIT;
    let policies: Vec<_> = (0..=MAX_PENDING)
        .map(|index| {
            let mut origin = f.origin.clone();
            origin.chat_id =
                ChatId::parse_str(&(1_700_000_000_000_000 + index as u64).to_string()).unwrap();
            f.broker.snapshot(&origin).unwrap()
        })
        .collect();
    let ask = |policy| {
        Box::pin(f.broker.authorize(
            policy,
            Fixture::operation(Key::SendMessage),
            deadline,
            &signal,
        ))
    };
    let mut held: Vec<_> = policies[..MAX_PENDING].iter().map(ask).collect();
    for wait in &mut held {
        assert!(futures::poll!(wait).is_pending());
    }
    assert_eq!(f.invalidations.get(), MAX_PENDING);
    let extra = &policies[MAX_PENDING];
    let mut overflow = ask(extra);
    assert!(matches!(
        futures::poll!(&mut overflow),
        Poll::Ready(Err(ScriptPolicyError::Busy))
    ));
    assert!(f.broker.views(&extra.origin, &extra.stamp).0.is_none());
    assert_eq!(f.invalidations.get(), MAX_PENDING);

    drop(held.pop().unwrap());
    let mut retry = ask(extra);
    assert!(futures::poll!(&mut retry).is_pending());
    assert!(f.broker.views(&extra.origin, &extra.stamp).0.is_some());
    drop(retry);
    drop(held);
    assert!(
        policies
            .iter()
            .all(|policy| f.broker.views(&policy.origin, &policy.stamp).0.is_none())
    );
}

#[tokio::test]
async fn a_full_chat_grant_list_still_allows_once_and_refuses_unknown_revocation() {
    let f = Fixture::new();
    let policy = f.broker.snapshot(&f.origin).unwrap();
    let signal = CancellationToken::new();
    let deadline = Instant::now() + APPROVAL_WAIT;
    let operation = |index| {
        let mut operation = Fixture::operation(Key::Schedule);
        operation.session_scope_digest = Some([u8::try_from(index).unwrap(); 32]);
        operation
    };
    for index in 0..MAX_GRANTS_PER_CHAT {
        let op = operation(index);
        let mut wait = Box::pin(f.broker.authorize(&policy, op.clone(), deadline, &signal));
        assert!(futures::poll!(&mut wait).is_pending());
        let approval = f.pending(&policy.stamp);
        assert!(approval.allows_session);
        f.decide(&approval, ScriptApprovalDecision::AllowSession)
            .unwrap();
        f.broker.recheck(wait.await.unwrap(), &op).unwrap();
    }
    let grants = f.broker.views(&f.origin, &policy.stamp).1;
    assert_eq!(grants.len(), MAX_GRANTS_PER_CHAT);
    let used = f.invalidations.get();
    for (chat_id, grant_id) in [
        (f.origin.chat_id.clone(), "missing-grant".into()),
        (
            ChatId::parse_str("1700000000000001").unwrap(),
            grants[0].grant_id.clone(),
        ),
    ] {
        assert_eq!(
            f.broker
                .revoke(RevokeScriptGrantRequest { chat_id, grant_id }),
            Err(ScriptPolicyError::Stale)
        );
    }
    assert_eq!(f.invalidations.get(), used);
    assert_eq!(f.broker.views(&f.origin, &policy.stamp).1, grants);

    let op = operation(MAX_GRANTS_PER_CHAT);
    let mut wait = Box::pin(f.broker.authorize(&policy, op.clone(), deadline, &signal));
    assert!(futures::poll!(&mut wait).is_pending());
    let approval = f.pending(&policy.stamp);
    assert!(!approval.allows_session);
    assert_eq!(
        f.decide(&approval, ScriptApprovalDecision::AllowSession),
        Err(ScriptPolicyError::Stale)
    );
    assert_eq!(f.pending(&policy.stamp).approval_id, approval.approval_id);
    f.decide(&approval, ScriptApprovalDecision::AllowOnce)
        .unwrap();
    f.broker.recheck(wait.await.unwrap(), &op).unwrap();
    assert_eq!(f.broker.views(&f.origin, &policy.stamp).1, grants);
}

#[tokio::test]
async fn invalid_approval_presentation_is_refused_before_occupying_capacity() {
    let f = Fixture::new();
    let policy = f.broker.snapshot(&f.origin).unwrap();
    let signal = CancellationToken::new();
    for (summary, details) in [
        (" \t", vec!["Synthetic detail".into()]),
        ("Synthetic approval", vec![" \n".into()]),
        ("Synthetic approval", vec!["x".into(); MAX_DETAIL_LINES + 1]),
        ("Synthetic approval", vec!["x".repeat(MAX_DETAIL_BYTES)]),
    ] {
        let mut op = Fixture::operation(Key::Schedule);
        op.presentation = ScriptApprovalPresentation {
            summary: summary.into(),
            details,
        };
        let mut wait =
            Box::pin(
                f.broker
                    .authorize(&policy, op, Instant::now() + APPROVAL_WAIT, &signal),
            );
        assert!(matches!(
            futures::poll!(&mut wait),
            Poll::Ready(Err(ScriptPolicyError::PermissionDenied(_)))
        ));
    }
    assert!(f.broker.views(&f.origin, &policy.stamp).0.is_none());
    assert_eq!(f.invalidations.get(), 0);
}

#[tokio::test]
async fn delete_requires_fresh_approval_even_for_the_same_scope() {
    let f = Fixture::new();
    let policy = f.broker.snapshot(&f.origin).unwrap();
    let signal = CancellationToken::new();
    let operation = Fixture::operation(Key::DeleteChat);
    for _ in 0..2 {
        let mut pending = Box::pin(f.broker.authorize(
            &policy,
            operation.clone(),
            Instant::now() + APPROVAL_WAIT,
            &signal,
        ));
        assert!(futures::poll!(&mut pending).is_pending());
        let approval = f.pending(&policy.stamp);
        assert!(!approval.allows_session);
        f.decide(&approval, ScriptApprovalDecision::AllowOnce)
            .unwrap();
        f.broker
            .recheck(pending.await.unwrap(), &operation)
            .unwrap();
        assert!(f.broker.views(&f.origin, &policy.stamp).1.is_empty());
    }
}

fn target_operation() -> ScriptOperation {
    let mut operation = Fixture::operation(Key::StartChat);
    operation.rules.push(Key::ChangeTarget);
    operation
}

#[tokio::test]
async fn exact_target_approval_requires_a_fresh_decision_without_changing_policy() {
    for value in [Value::Ask, Value::Allow] {
        let f = Fixture::with_change_target(value);
        let policy = f.broker.snapshot(&f.origin).unwrap();
        let operation = target_operation();
        let signal = CancellationToken::new();
        for attempt in 0..2 {
            let mut pending = Box::pin(f.broker.authorize_with_mode(
                &policy,
                operation.clone(),
                ScriptApprovalMode::ExactTarget,
                Instant::now() + APPROVAL_WAIT,
                &signal,
            ));
            assert!(futures::poll!(&mut pending).is_pending());
            let approval = f.pending(&policy.stamp);
            assert!(!approval.allows_session);
            assert_eq!(
                f.decide(&approval, ScriptApprovalDecision::AllowSession),
                Err(ScriptPolicyError::Stale)
            );
            f.decide(&approval, ScriptApprovalDecision::AllowOnce)
                .unwrap();
            let permit = pending.await.unwrap();
            let mut selection = operation.clone();
            if attempt == 0 {
                selection.exact_digest = [3; 32];
                assert!(matches!(
                    f.broker.recheck(permit, &selection),
                    Err(ScriptPolicyError::Stale)
                ));
            } else {
                let disclosure = f.broker.recheck(permit, &selection).unwrap();
                assert_eq!(disclosure.policy.stamp, policy.stamp);
                assert_eq!(disclosure.policy.effective, policy.effective);
                f.stamp.set(2);
                assert_eq!(
                    f.broker.recheck_disclosure(&disclosure),
                    Err(ScriptPolicyError::Stale)
                );
            }
        }
    }
}

fn unrestricted_parent_operation() -> ScriptOperation {
    let mut operation = target_operation();
    operation.session_scope_digest = None;
    operation
}

#[tokio::test]
async fn unrestricted_parent_start_follows_change_target_without_a_session_grant() {
    use ScriptTurnProfile::{Interactive, Unattended};
    for profile in [Interactive, Unattended] {
        let mut f = Fixture::with_change_target(Value::Allow);
        f.origin.profile = profile;
        let policy = f.broker.snapshot(&f.origin).unwrap();
        let signal = CancellationToken::new();
        let permit = f
            .broker
            .authorize(
                &policy,
                unrestricted_parent_operation(),
                Instant::now(),
                &signal,
            )
            .await
            .unwrap();
        assert_eq!(permit.approval_wait(), Duration::ZERO);
        f.broker
            .recheck(permit, &unrestricted_parent_operation())
            .unwrap();
        assert_eq!(f.invalidations.get(), 0);
        assert_eq!(f.broker.views(&f.origin, &policy.stamp), (None, Vec::new()));
        for (start_chat, change_target, cause) in [
            (Value::Allow, Value::Ask, Some(DenialCause::TurnProfile)),
            (Value::Ask, Value::Allow, Some(DenialCause::TurnProfile)),
            (Value::Allow, Value::Deny, Some(DenialCause::Rule)),
        ] {
            let mut f = Fixture::with_rules(start_chat, change_target);
            f.origin.profile = profile;
            let policy = f.broker.snapshot(&f.origin).unwrap();
            let mut pending = Box::pin(f.broker.authorize(
                &policy,
                unrestricted_parent_operation(),
                Instant::now() + APPROVAL_WAIT,
                &signal,
            ));
            if profile == Interactive && change_target != Value::Deny {
                assert!(futures::poll!(&mut pending).is_pending());
                let approval = f.pending(&policy.stamp);
                assert!(!approval.allows_session);
                assert_eq!(
                    f.decide(&approval, ScriptApprovalDecision::AllowSession),
                    Err(ScriptPolicyError::Stale)
                );
                f.decide(&approval, ScriptApprovalDecision::AllowOnce)
                    .unwrap();
                f.broker
                    .recheck(pending.await.unwrap(), &unrestricted_parent_operation())
                    .unwrap();
                assert_eq!(f.broker.views(&f.origin, &policy.stamp), (None, Vec::new()));
            } else {
                assert!(matches!(
                    futures::poll!(&mut pending),
                    Poll::Ready(Err(ScriptPolicyError::PermissionDenied(actual))) if actual == cause
                ));
            }
        }
    }
}

#[tokio::test]
async fn exact_target_ignores_an_existing_policy_grant() {
    let f = Fixture::new();
    let policy = f.broker.snapshot(&f.origin).unwrap();
    let operation = target_operation();
    let signal = CancellationToken::new();
    let deadline = Instant::now() + APPROVAL_WAIT;
    let mut normal = Box::pin(
        f.broker
            .authorize(&policy, operation.clone(), deadline, &signal),
    );
    assert!(futures::poll!(&mut normal).is_pending());
    f.decide(
        &f.pending(&policy.stamp),
        ScriptApprovalDecision::AllowSession,
    )
    .unwrap();
    f.broker.recheck(normal.await.unwrap(), &operation).unwrap();
    assert!(f.broker.matching_grant(&policy, &operation).is_some());
    let mut exact = Box::pin(f.broker.authorize_with_mode(
        &policy,
        operation,
        ScriptApprovalMode::ExactTarget,
        deadline,
        &signal,
    ));
    assert!(futures::poll!(&mut exact).is_pending());
    f.decide(&f.pending(&policy.stamp), ScriptApprovalDecision::Deny)
        .unwrap();
    assert!(matches!(exact.await, Err(ScriptPolicyError::UserDenied)));
}

#[tokio::test]
async fn exact_target_refuses_denied_legacy_and_unattended_starts_but_resume_uses_policy() {
    use ScriptTurnProfile::{Interactive, Unattended};
    for (value, profile, legacy) in [
        (Value::Deny, Interactive, false),
        (Value::Allow, Interactive, true),
        (Value::Allow, Unattended, false),
        (Value::Ask, Unattended, false),
    ] {
        let mut f = Fixture::with_change_target(value);
        f.origin.profile = profile;
        f.origin.legacy = legacy;
        let policy = f.broker.snapshot(&f.origin).unwrap();
        let signal = CancellationToken::new();
        let deadline = Instant::now() + APPROVAL_WAIT;
        let mut start = Box::pin(f.broker.authorize_with_mode(
            &policy,
            target_operation(),
            ScriptApprovalMode::ExactTarget,
            deadline,
            &signal,
        ));
        assert!(matches!(
            futures::poll!(&mut start),
            Poll::Ready(Err(ScriptPolicyError::PermissionDenied(_)))
        ));
        assert_eq!(f.invalidations.get(), 0);
        if profile == Unattended {
            let mut resume = Fixture::operation(Key::ResumeChat);
            resume.rules.push(Key::ChangeTarget);
            let permit = f
                .broker
                .authorize(&policy, resume.clone(), deadline, &signal)
                .await;
            if value == Value::Allow {
                f.broker.recheck(permit.unwrap(), &resume).unwrap();
            } else {
                assert!(matches!(
                    permit,
                    Err(ScriptPolicyError::PermissionDenied(_))
                ));
            }
        }
    }
}

#[tokio::test]
async fn authorization_reports_exact_policy_denial_causes() {
    use garcon_contract::script_permissions::ScriptRuleConstraint as Constraint;
    for (rule, profile, expected) in [
        (
            EffectiveScriptRule {
                value: Value::Deny,
                constraint: None,
            },
            ScriptTurnProfile::Interactive,
            Some(DenialCause::Rule),
        ),
        (
            EffectiveScriptRule {
                value: Value::Deny,
                constraint: Some(Constraint::TurnProfile),
            },
            ScriptTurnProfile::Interactive,
            Some(DenialCause::TurnProfile),
        ),
        (
            EffectiveScriptRule {
                value: Value::Allow,
                constraint: None,
            },
            ScriptTurnProfile::EmitOnly,
            Some(DenialCause::TurnProfile),
        ),
    ] {
        let broker = ScriptApprovalBroker::with_activities(
            Rc::new(move |_| {
                Some(CurrentScriptPolicy {
                    stamp: ScriptPolicyStamp {
                        workspace_generation: "workspace-1".into(),
                        executor_generation: "executor-1".into(),
                        chat_generation: 1,
                    },
                    effective: [(Key::ReadChat, rule)].into_iter().collect(),
                })
            }),
            Rc::new(|_| {}),
            Rc::new(ManualClock::new(300_000)),
            garcon_chats::script_activities::ScriptActivityStore::no_notify(),
        );
        let origin = ScriptOrigin {
            chat_id: ChatId::parse_str("1700000000000000").unwrap(),
            transcript_view_id: "view-a".into(),
            agent_ownership_epoch: "owner-a".into(),
            executor_id: "executor-a".into(),
            turn_id: "turn-a".into(),
            profile,
            legacy: false,
        };
        let snapshot = broker.snapshot(&origin).unwrap();
        let error = broker
            .authorize(
                &snapshot,
                Fixture::operation(Key::ReadChat),
                Instant::now() + std::time::Duration::from_secs(30),
                &CancellationToken::new(),
            )
            .await
            .err()
            .unwrap();
        assert_eq!(error.denial_cause(), expected);
    }
}
