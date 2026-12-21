use garcon_js::Number;
use tokio::task::LocalSet;

use crate::pull_request_reviews::{
    database::{NormalPayload, ReviewDb},
    repository_commands::RepositoryUpdate,
    test_fixtures::{NOW, pending_scan, pull, repository},
};

use super::*;

const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const NEW_HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn list(head: &str) -> PullRequestListResult {
    serde_json::from_value(serde_json::json!({
        "repo": {"nameWithOwner": "acme/repo", "url": "https://github.com/acme/repo"},
        "viewerLogin": null,
        "pulls": [pull(7, head)]
    }))
    .unwrap()
}

fn identity() -> GhRepositoryIdentity {
    gh_repository_identity("acme/repo", "https://github.com/acme/repo").unwrap()
}

async fn open(root: &std::path::Path) -> (ReviewDb, ScanCheckpoint) {
    let (db, _) = ReviewDb::open(root, NOW, |_| {}).await.unwrap();
    let checkpoint = db
        .reserve_settlement(NormalPayload::Snapshot)
        .await
        .unwrap()
        .write(|store| {
            let repo = repository("repo");
            store.insert_repository(&repo, &pending_scan(), &[pull(7, HEAD)])?;
            Ok(store.prepare_scan(&repo.id, repo.updated_at)?.unwrap())
        })
        .unwrap()
        .await
        .unwrap();
    (db, checkpoint)
}

#[tokio::test]
async fn stale_list_and_failure_cannot_overwrite_repository_update() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (db, checkpoint) = open(root.path()).await;
            db.reserve_settlement(NormalPayload::Snapshot)
                .await
                .unwrap()
                .write_references({
                    let checkpoint = checkpoint.clone();
                    move |store, delta| {
                        let repo = store.require_repository("repo")?;
                        let mut input = repo.input;
                        input.settings.auto_review = true;
                        store.save_repository(
                            RepositoryUpdate {
                                id: repo.id,
                                expected_updated_at: checkpoint.updated_at,
                                input,
                                viewer_login: None,
                                posting: false,
                                now: NOW,
                            },
                            delta,
                        )
                    }
                })
                .unwrap()
                .await
                .unwrap();
            db.reserve_settlement(NormalPayload::Snapshot)
                .await
                .unwrap()
                .write_scan(move |store| {
                    let revision = store.revision()?;
                    assert!(!store.record_scan_failure(
                        "repo",
                        &checkpoint.updated_at,
                        PullRequestReviewScanStatus::Failed,
                        "stale failure".into()
                    )?);
                    assert!(matches!(
                        store.apply_scan(checkpoint, identity(), list(NEW_HEAD), NOW)?,
                        ScanOutcome::Stale
                    ));
                    assert_eq!(store.revision()?, revision);
                    assert_eq!(store.pulls("repo")?[0].head_ref_oid, HEAD);
                    assert_eq!(
                        store.require_repository("repo")?.scan.status,
                        PullRequestReviewScanStatus::Pending
                    );
                    Ok(())
                })
                .unwrap()
                .await
                .unwrap();
            db.close().await;
        })
        .await;
}

#[tokio::test]
async fn an_intervening_run_change_invalidates_a_resumed_scan_segment() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let (db, checkpoint) = open(root.path()).await;
            let applied = db
                .reserve_settlement(NormalPayload::Snapshot)
                .await
                .unwrap()
                .write_scan(move |store| {
                    store.apply_scan(checkpoint, identity(), list(NEW_HEAD), NOW)
                })
                .unwrap()
                .await
                .unwrap();
            let ScanOutcome::Applied {
                repository,
                checkpoint,
                ..
            } = applied
            else {
                panic!("scan was not applied")
            };
            db.reserve_settlement(NormalPayload::Small)
                .await
                .unwrap()
                .write(|store| store.queue_review("repo", Number(7.0), NOW))
                .unwrap()
                .await
                .unwrap();
            let result = db
                .reserve_settlement(NormalPayload::Small)
                .await
                .unwrap()
                .write_scan(move |store| {
                    store.evaluate_pull(
                        &checkpoint,
                        EvaluatePull {
                            pull: pull(7, NEW_HEAD),
                            settings: repository.input.settings,
                            now: NOW,
                            head_observed_at: NOW,
                            started_in_last_day: 0,
                        },
                    )
                })
                .unwrap()
                .await
                .unwrap();
            assert!(matches!(result, PullEvaluation::Stale));
            db.close().await;
        })
        .await;
}
