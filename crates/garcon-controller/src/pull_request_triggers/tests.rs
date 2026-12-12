use garcon_js::ManualClock;
use garcon_stores::{
    auth::store::{AuthAccount, AuthAccountStore},
    workflows::{WorkflowJournalOptions, errors::WorkflowStoreErrorKind},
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
