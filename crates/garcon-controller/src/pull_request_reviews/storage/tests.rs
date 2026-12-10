use garcon_base::{panic_containment::test_fault, reference_retention::ReferenceWrites};
use garcon_contract::pull_request_reviews::PullRequestReviewNewChatTarget;
use garcon_stores::pull_request_reviews::{
    database::NormalPayload, repository_commands::RepositoryUpdate,
};
use serde_json::json;
use tokio::task::LocalSet;

use super::*;
use crate::pull_request_reviews::test_support::{NOW, scan, stored_repository};

async fn connect(storage: &ReviewStorage, id: &'static str) {
    storage
        .db
        .reserve_settlement(NormalPayload::Snapshot)
        .await
        .unwrap()
        .write_references(move |store, delta| {
            let mut repo = stored_repository(
                id,
                &format!("acme/{id}"),
                &format!("https://github.com/acme/{id}"),
                "/work",
                &json!({}),
            );
            repo.updated_at = garcon_js::clock::to_iso_string(NOW)?;
            repo.created_at = repo.updated_at.clone();
            let PullRequestReviewNewChatTarget::NewChat(target) = &mut repo.input.target;
            target.api_provider_id = Some("shared".into());
            store.connect_repository(repo, scan(None), Vec::new(), delta)
        })
        .unwrap()
        .await
        .unwrap();
}

#[tokio::test]
async fn seed_and_ordered_deltas_keep_shared_references_until_their_last_repository() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let storage = ReviewStorage::open(root.path(), NOW).await.unwrap();
            connect(&storage, "first").await;
            connect(&storage, "second").await;
            storage.close().await;

            let storage = ReviewStorage::open(root.path(), NOW).await.unwrap();
            assert!(storage.references_provider("shared"));
            assert!(!storage.references_provider("new"));
            let observed = Rc::new(RefCell::new(Vec::new()));
            let leases = ReferenceWrites::default();
            storage.bind_invalidation(Rc::new({
                let (storage, observed) = (Rc::downgrade(&storage), observed.clone());
                move |revision| {
                    let storage = storage.upgrade().unwrap();
                    observed.borrow_mut().push((
                        revision,
                        storage.references_provider("shared"),
                        storage.references_provider("new"),
                    ));
                    Ok(())
                }
            }));
            let slot = storage
                .db
                .reserve_settlement(NormalPayload::Snapshot)
                .await
                .unwrap();
            let (entered, parked) = tokio::sync::oneshot::channel();
            let (release, held) = std::sync::mpsc::sync_channel(1);
            let reply = slot
                .write_references(move |store, delta| {
                    entered.send(()).unwrap();
                    held.recv_timeout(std::time::Duration::from_secs(10))
                        .map_err(Box::<dyn std::error::Error>::from)?;
                    let mut repo = store.require_repository("first")?;
                    let PullRequestReviewNewChatTarget::NewChat(target) = &mut repo.input.target;
                    target.api_provider_id = Some("new".into());
                    store.save_repository(
                        RepositoryUpdate {
                            id: repo.id,
                            expected_updated_at: repo.updated_at,
                            input: repo.input,
                            viewer_login: repo.viewer_login,
                            posting: false,
                            now: NOW,
                        },
                        delta,
                    )
                })
                .unwrap();
            let requester = storage.retain_through_settlement(
                reply,
                vec![leases.retain(["shared".into(), "new".into()])],
                |_| {},
            );
            parked.await.unwrap();
            drop(requester);
            assert!(leases.contains("shared") && leases.contains("new"));
            assert!(!storage.references_provider("new"));
            release.send(()).unwrap();
            storage.settlements.close();
            storage.settlements.wait().await;
            assert!(!leases.contains("shared") && !leases.contains("new"));
            assert!(storage.references_provider("shared") && storage.references_provider("new"));
            let removed = storage
                .db
                .reserve_settlement(NormalPayload::Snapshot)
                .await
                .unwrap()
                .write_references(|store, delta| {
                    let repo = store.require_repository("second")?;
                    store.disconnect_repository("second", &repo.updated_at, false, delta)
                })
                .unwrap()
                .await
                .unwrap();
            assert_eq!(
                *observed.borrow(),
                [
                    (removed.revision - 1, true, true),
                    (removed.revision, false, true)
                ]
            );
            storage.close().await;
        })
        .await;
}

#[tokio::test]
async fn provider_predicate_fails_closed_on_projection_unwind_and_worker_loss() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            let storage = ReviewStorage::open(root.path(), NOW).await.unwrap();
            assert!(!storage.references_provider("unreferenced"));
            {
                let _plant = test_fault::arm_once("review_references.install");
                connect(&storage, "first").await;
                assert!(storage.references_provider("unreferenced"));
                assert!(!storage.db.is_sealed());
            }
            let leases = ReferenceWrites::default();
            let lost = storage
                .db
                .reserve_settlement(NormalPayload::Small)
                .await
                .unwrap()
                .write::<()>(|_| panic!("synthetic review worker loss"))
                .unwrap();
            let result = storage
                .retain_through_settlement(lost, vec![leases.retain(["held".into()])], |_| {})
                .await
                .unwrap();
            assert!(result.is_err());
            assert!(storage.db.is_sealed());
            assert!(storage.references_provider("unreferenced"));
            assert!(leases.contains("held"));
            storage.close().await;
            assert!(!leases.contains("held"));
        })
        .await;
}

#[tokio::test]
async fn a_read_during_a_scan_does_not_consume_the_final_status_revision() {
    use garcon_contract::pull_request_reviews::{
        PullRequestAutoReviewStatus as Status, PullRequestReviewScanStatus,
    };
    use garcon_stores::pull_request_reviews::store::PullRequestReviewStore;

    LocalSet::new()
        .run_until(async {
            for observe in [None, Some(false), Some(true)] {
                let root = tempfile::tempdir().unwrap();
                let storage = ReviewStorage::open(root.path(), NOW).await.unwrap();
                connect(&storage, "repo").await;
                let notices = Rc::new(RefCell::new(Vec::new()));
                let status = Rc::new(Cell::new(Status::Off));
                storage.bind_invalidation(Rc::new({
                    let (notices, status) = (notices.clone(), status.clone());
                    move |revision| {
                        notices.borrow_mut().push((revision, status.get()));
                        Ok(())
                    }
                }));
                storage
                    .db
                    .reserve_settlement(NormalPayload::Small)
                    .await
                    .unwrap()
                    .write_scan(|store| {
                        let mut captured = scan(None);
                        captured.status = PullRequestReviewScanStatus::Pending;
                        store.record_scan("repo", &captured, None)
                    })
                    .unwrap()
                    .await
                    .unwrap();
                assert!(notices.borrow().is_empty());

                let read = async || {
                    let rows = storage
                        .db
                        .reserve_settlement(NormalPayload::Snapshot)
                        .await
                        .unwrap()
                        .read(PullRequestReviewStore::snapshot_rows)
                        .unwrap()
                        .await
                        .unwrap();
                    (storage.serve_snapshot_revision(rows.revision), status.get())
                };
                let before = if let Some(mutate) = observe {
                    let interim = tokio::time::timeout(std::time::Duration::from_secs(10), read())
                        .await
                        .unwrap();
                    assert_eq!(interim, (2, Status::Off));
                    if mutate {
                        connect(&storage, "other").await;
                        assert_eq!(notices.borrow_mut().pop(), Some((3, Status::Off)));
                        assert_eq!(read().await, (3, Status::Off));
                        3
                    } else {
                        2
                    }
                } else {
                    1
                };
                status.set(Status::Eligible);
                storage.scan_projection_installed();
                assert_eq!(*notices.borrow(), [(before + 1, Status::Eligible)]);
                assert_eq!(read().await, (before + 1, Status::Eligible));
                let db_revision = storage
                    .db
                    .reserve_settlement(NormalPayload::Small)
                    .await
                    .unwrap()
                    .read(PullRequestReviewStore::revision)
                    .unwrap()
                    .await
                    .unwrap();
                assert_eq!(db_revision, if observe == Some(true) { 3 } else { 2 });
                storage.close().await;
            }
        })
        .await;
}
