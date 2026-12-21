use std::{cell::Cell, collections::BTreeMap};

use garcon_contract::workflows::{WorkflowBundle, WorkflowSemanticsVersion};
use garcon_js::ManualClock;
use garcon_stores::{
    auth::store::{AuthAccount, AuthAccountStore},
    pull_request_reviews::database::{NormalPayload, ReviewDb},
    workflows::{
        WorkflowJournalOptions,
        errors::WorkflowStoreErrorKind,
        records::{DeleteDefinitionRequest, PinnedBundle, PublishRequest, Receipt},
    },
};
use tokio::task::LocalSet;

use super::*;

fn grant() -> PullRequestTriggerGrant {
    PullRequestTriggerGrant {
        config: serde_json::from_value(json!({
            "connectionId": "repo", "definitionId": "definition", "revision": 1,
            "target": {"executorId": "local", "projectPath": "/work/repo", "agentId": "shell"},
            "budget": {"maxLaunches": 1}, "fixedInputs": {}, "eventInputs": {},
            "filters": {"skipDrafts": true, "trustedAuthorsOnly": true, "onlyWhenReviewRequested": false},
            "debounceMinutes": 1, "dailyLimit": 1, "maxFirings": 1
        })).unwrap(),
        plan_digest: "synthetic".into(),
        consent_digest: "synthetic".into(),
        actor: "account:synthetic-owner".into(),
        username: Some("reviewer".into()),
        credential_revision: Some(1),
        posting_actor: None,
    }
}

#[tokio::test]
async fn evaluator_congestion_closes_the_receipt_but_journal_unavailability_stays_unknown() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (journal, _) = WorkflowJournal::open(
                root.path(),
                WorkflowJournalOptions {
                    clock: Rc::new(ManualClock::new(1_000)),
                    retain_executor_references: None,
                    retain_provider_references: None,
                    store: Default::default(),
                },
            )
            .await
            .unwrap();
            let grant = grant();
            let identity = FiringIdentity::new(
                &PullRequestTriggerClaim {
                    id: "synthetic-claim".into(),
                    trigger_id: "trigger".into(),
                    generation: 1,
                    event: EligiblePull {
                        number: 7,
                        head: "a".repeat(40),
                    },
                },
                &grant,
            );
            let lookup = || {
                journal.recorded_triggered_start(
                    identity.receipt.clone(),
                    grant.config.definition_id.clone(),
                    1,
                    identity.origin.clone(),
                )
            };
            let outcome = |code| identity.failed(&journal, &grant, Some(code));
            assert_eq!(
                outcome(ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE)
                    .await
                    .unwrap(),
                PullRequestClaimOutcome::Unknown
            );
            assert!(lookup().await.unwrap().is_none());
            assert_eq!(
                outcome(ErrorCode::WORKFLOW_EVALUATION_BUSY).await.unwrap(),
                PullRequestClaimOutcome::Refused
            );
            assert_eq!(
                lookup().await.unwrap_err().kind,
                WorkflowStoreErrorKind::Conflict
            );
            journal.close().await;
        })
        .await;
}

#[tokio::test]
async fn credential_revision_changes_revoke_a_grant_and_its_active_generation() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let clock = Rc::new(ManualClock::new(1_000));
            let auth = AuthAccountStore::open(root.path().to_str().unwrap(), clock.clone())
                .await
                .unwrap();
            let original = auth.snapshot().await.unwrap();
            let mut account = AuthAccount {
                owner_key: "synthetic-owner".into(),
                credential_revision: 1,
                username: "reviewer".into(),
                password_hash: "synthetic-hash".into(),
                created_at: None,
            };
            auth.commit(&original, || Ok((account.clone(), ())))
                .await
                .unwrap();
            let service = Rc::new(PullRequestTriggers {
                reviews: Weak::new(),
                workflows: None,
                clock,
                admissions: RefCell::default(),
                posting_runs: RefCell::default(),
                authority: TriggerAuthority::new(Some(auth.clone())),
                auth_subscription: RefCell::default(),
            });
            service.watch_authority();
            let grant = grant();
            let active = service.generation_signal(&PullRequestTriggerGeneration {
                id: "trigger".into(),
                generation: 1,
            });
            assert!(service.grant_actor_current(&grant));
            assert!(!active.is_cancelled());
            let snapshot = auth.snapshot().await.unwrap();
            account.credential_revision = 2;
            auth.commit(&snapshot, || Ok((account, ()))).await.unwrap();
            assert!(active.is_cancelled());
            assert!(!service.grant_actor_current(&grant));
            assert!(service.grant_actor_current(&PullRequestTriggerGrant {
                credential_revision: Some(2),
                ..grant
            }));
        })
        .await;
}

#[tokio::test]
async fn replacement_requires_the_workflow_head_guard_while_initial_enrollment_does_not() {
    LocalSet::new()
        .run_until(async {
            let service = Rc::new(PullRequestTriggers {
                reviews: Weak::new(),
                workflows: None,
                clock: Rc::new(ManualClock::new(1_000)),
                admissions: RefCell::default(),
                posting_runs: RefCell::default(),
                authority: TriggerAuthority::new(None),
                auth_subscription: RefCell::default(),
            });
            let grant = grant();
            let signal = CancellationToken::new();
            assert!(
                service
                    .retain_replacement_definition_head(None, &grant.config, &signal)
                    .await
                    .unwrap()
                    .is_none()
            );
            let error = service
                .retain_replacement_definition_head(Some(&grant), &grant.config, &signal)
                .await
                .err()
                .unwrap();
            assert_eq!(
                as_domain_error(error.as_ref()).map(|error| error.code),
                Some(ErrorCode::WORKFLOW_STORAGE_UNAVAILABLE)
            );
        })
        .await;
}

fn trigger_view() -> PullRequestTriggerView {
    PullRequestTriggerView {
        id: "trigger".into(),
        config: grant().config,
        generation: 2,
        enabled: true,
        baseline_established: false,
        pending_claim: false,
        remaining_firings: 1,
    }
}

fn workflow_bundle(source: &str) -> PinnedBundle {
    let bundle = WorkflowBundle {
        entry: "main.py".into(),
        semantics_version: WorkflowSemanticsVersion::Monty,
        files: BTreeMap::from([("main.py".into(), source.into())]),
    };
    PinnedBundle {
        digest: bundle.digest(),
        bundle,
    }
}

fn journal_receipt(operation: &str) -> Receipt {
    Receipt {
        actor: "account:synthetic-owner".into(),
        operation_id: operation.into(),
        intent_digest: workflow_json_digest(json!({ "operation": operation })),
    }
}

#[tokio::test]
async fn dropped_enable_waiter_keeps_the_definition_head_retained_until_the_blocked_worker_settles()
{
    LocalSet::new()
        .run_until(async {
            let reviews_root = tempfile::tempdir().unwrap();
            let (db, _) = ReviewDb::open(reviews_root.path(), 1_000, |_| {})
                .await
                .unwrap();
            let journal_root = tempfile::tempdir().unwrap();
            let (journal, _) = WorkflowJournal::open(
                journal_root.path(),
                WorkflowJournalOptions {
                    clock: Rc::new(ManualClock::new(1_000)),
                    retain_executor_references: None,
                    retain_provider_references: None,
                    store: Default::default(),
                },
            )
            .await
            .unwrap();
            journal
                .publish(PublishRequest {
                    receipt: journal_receipt("publish-1"),
                    definition_id: "definition".into(),
                    name: "Synthetic".into(),
                    expected_head: None,
                    bundle: workflow_bundle("x = 1"),
                })
                .await
                .unwrap();
            let head = journal
                .retain_definition_head("definition".into(), 1)
                .await
                .unwrap();
            let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
            let (release_tx, release_rx) = std::sync::mpsc::sync_channel::<()>(1);
            let blocker = db
                .reserve_public(NormalPayload::Small, &CancellationToken::new())
                .await
                .unwrap();
            let blocked_reply = blocker
                .write(move |_| -> StoreResult<()> {
                    let _ = entered_tx.send(());
                    release_rx
                        .recv_timeout(std::time::Duration::from_secs(10))
                        .map_err(|_| review_storage_unavailable())?;
                    Ok(())
                })
                .unwrap();
            entered_rx.await.unwrap();
            let permit = db
                .reserve_public(NormalPayload::Small, &CancellationToken::new())
                .await
                .unwrap();
            let access = ReviewRequest::testing();
            let committed = Rc::new(Cell::new(false));
            let (baseline_tx, baseline_rx) = tokio::sync::oneshot::channel();
            let mut waiter = Box::pin(PullRequestTriggers::settle_trigger_enable(
                &access,
                permit,
                |_| -> StoreResult<PullRequestTriggerView> { Ok(trigger_view()) },
                Some(head),
                {
                    let committed = committed.clone();
                    move || {
                        committed.set(true);
                        let _ = baseline_tx.send(());
                    }
                },
            ));
            assert!(futures::poll!(waiter.as_mut()).is_pending());
            drop(waiter);
            let error = journal
                .publish(PublishRequest {
                    receipt: journal_receipt("publish-2"),
                    definition_id: "definition".into(),
                    name: "Synthetic".into(),
                    expected_head: Some(1),
                    bundle: workflow_bundle("x = 2"),
                })
                .await
                .err()
                .unwrap();
            assert_eq!(error.kind, WorkflowStoreErrorKind::Conflict);
            let error = journal
                .delete_definition(DeleteDefinitionRequest {
                    receipt: journal_receipt("delete-1"),
                    definition_id: "definition".into(),
                    expected_head: 1,
                })
                .await
                .err()
                .unwrap();
            assert_eq!(error.kind, WorkflowStoreErrorKind::Conflict);
            assert!(!committed.get());
            release_tx.send(()).unwrap();
            baseline_rx.await.unwrap();
            assert!(committed.get());
            journal
                .publish(PublishRequest {
                    receipt: journal_receipt("publish-3"),
                    definition_id: "definition".into(),
                    name: "Synthetic".into(),
                    expected_head: Some(1),
                    bundle: workflow_bundle("x = 2"),
                })
                .await
                .unwrap();
            drop(blocked_reply);
            journal.close().await;
            db.close().await;
        })
        .await;
}
