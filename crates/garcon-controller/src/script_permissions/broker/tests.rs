use std::cell::Cell;

use garcon_contract::script_permissions::{
    EffectiveScriptRule, ScriptPermissionKey as Key, ScriptPermissionValue as Value,
};
use garcon_js::clock::ManualClock;

use super::*;

struct Fixture {
    broker: ScriptApprovalBroker,
    origin: ScriptOrigin,
    stamp: Rc<Cell<u64>>,
    invalidations: Rc<Cell<usize>>,
}

impl Fixture {
    fn new() -> Self {
        let stamp = Rc::new(Cell::new(1));
        let invalidations = Rc::new(Cell::new(0));
        let broker = ScriptApprovalBroker::new(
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
                            (Key::RemoveAgent, Value::Ask),
                            (Key::ReadChat, Value::Deny),
                        ]
                        .into_iter()
                        .map(|(key, value)| {
                            (
                                key,
                                EffectiveScriptRule {
                                    value,
                                    global_value: value,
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
        Fixture::operation(Key::RemoveAgent),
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
        Err(ScriptPolicyError::PermissionDenied)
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
            Fixture::operation(Key::RemoveAgent),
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
        Fixture::operation(Key::RemoveAgent),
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
        Err(ScriptPolicyError::PermissionDenied)
    ));
    assert_eq!(f.invalidations.get(), 2);
}
